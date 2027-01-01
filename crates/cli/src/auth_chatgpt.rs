//! `oxagent auth chatgpt` — the operator-facing sign-in for ChatGPT-plan
//! profiles.
//!
//! The loopback callback listener is shared plumbing
//! (`subscription::bind_callback` / `wait_for_callback`); this command owns
//! the terminal-shaped hosting of it: open the browser, wait for the
//! callback, exchange, store, and report. The summary printed afterwards
//! gives the account, the granted scopes (calling out the plan scope
//! explicitly), and the signature verification level — never a token.

use clap::Subcommand;
use runtime::llm_providers::subscription::{
    begin, bind_callback, exchange, wait_for_callback, CredentialStore, ExchangeOutcome, PLAN_SCOPE,
};

#[derive(Subcommand, Debug)]
pub(crate) enum ChatGptAuthAction {
    /// Sign in with ChatGPT (opens the system browser; stores the credential)
    Login {
        /// Reuse this account's issued OxAgent client ID from another host
        #[arg(long, value_parser = issued_client_id)]
        client_id: Option<String>,
    },
    /// Show the stored credential's account, scopes, and expiry (never tokens)
    Status,
    /// Remove the stored credential
    Logout,
}

pub(crate) async fn command_chatgpt_auth(action: ChatGptAuthAction) -> anyhow::Result<()> {
    match action {
        ChatGptAuthAction::Login { client_id } => login(client_id.as_deref()).await,
        ChatGptAuthAction::Status => status(),
        ChatGptAuthAction::Logout => logout(),
    }
}

fn issued_client_id(value: &str) -> Result<String, String> {
    if value.strip_prefix("oaiapp_").is_some_and(|suffix| {
        !suffix.is_empty()
            && value.len() <= 256
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    }) {
        Ok(value.to_owned())
    } else {
        Err("expected an issued OxAgent client ID beginning with oaiapp_".into())
    }
}

async fn login(imported_client_id: Option<&str>) -> anyhow::Result<()> {
    let store = CredentialStore::default_location()?;
    let existing = store.load()?;
    if imported_client_id.is_some() && existing.is_some() {
        anyhow::bail!("This host already has a ChatGPT credential. Run login without --client-id to renew it.");
    }
    let host_id = store.load_or_create_host_id()?;
    let registration = store.registration(&host_id, existing.as_ref())?;
    if let (Some(imported), Some(saved)) = (imported_client_id, &registration) {
        if imported != saved.client_id {
            anyhow::bail!(
                "The supplied client ID differs from this host's saved ChatGPT registration."
            );
        }
    }
    let active = existing
        .as_ref()
        .filter(|record| record.ext_agent_host_id == host_id);
    let client_id = active
        .map(|record| record.client_id.as_str())
        .or(registration
            .as_ref()
            .map(|record| record.client_id.as_str()))
        .or(imported_client_id);
    let id_token_hint = active.and_then(|record| record.id_token.as_deref());
    let client = reqwest::Client::new();
    let mut retry_id = None;
    let record = loop {
        let bound = bind_callback().await?;
        let redirect_uri = bound.redirect_uri;
        let request = begin(
            &host_id,
            &redirect_uri,
            retry_id.as_deref().or(client_id),
            id_token_hint,
        )?;
        println!("Sign in with ChatGPT — the browser should open; if it does not, visit:");
        println!("  {}", request.url);
        open_browser(&request.url);
        println!("Waiting for the callback on {redirect_uri} …");

        let params = wait_for_callback(bound.listener).await?;

        match exchange(&client, &request.pending, &params, &host_id).await? {
            ExchangeOutcome::Connected(record) => break *record,
            ExchangeOutcome::Reauthorize { client_id } if retry_id.is_none() => {
                retry_id = Some(client_id);
                println!("ChatGPT rejected the one-time code. Please use the new sign-in tab.");
            }
            ExchangeOutcome::Reauthorize { .. } => {
                anyhow::bail!("ChatGPT rejected both sign-in attempts (invalid_grant).")
            }
        }
    };
    if let Some(registration) = registration {
        registration.validate(&record)?;
    }
    if imported_client_id.is_some() {
        if !record.has_plan_scope() {
            anyhow::bail!("ChatGPT approved identity sign-in but did not grant plan usage.");
        }
        if store.load()?.is_some() {
            anyhow::bail!("Another sign-in completed on this host. Its credential was preserved.");
        }
    }
    store.save(&record)?;

    println!(
        "Signed in to ChatGPT as {}.",
        record.email.as_deref().unwrap_or("<unknown account>")
    );
    if let Some(subject) = &record.subject {
        println!("  subject: {subject}");
    }
    println!(
        "  issuer: {}",
        record.issuer.as_deref().unwrap_or("<unknown issuer>")
    );
    println!("  client id: {}", record.client_id);
    println!("  scopes: {}", record.scopes.join(" "));
    if record.has_plan_scope() {
        println!("  plan scope: present — ChatGPT-plan profiles can use this sign-in.");
    } else {
        println!(
            "  plan scope: MISSING ({PLAN_SCOPE}) — the sign-in authenticates the account \
             but cannot spend the ChatGPT plan; sign in again and approve the plan scope."
        );
    }
    if let Some(expires_at) = record.access_token_expires_at() {
        println!(
            "  access token expires: {}",
            expires_at.format("%Y-%m-%d %H:%M:%S UTC")
        );
    }
    println!(
        "  refresh: {}",
        if record.can_refresh() {
            "available (the refresh token rotates — every renewal rewrites the stored \
             credential)"
        } else {
            "unavailable — sign in again when the access token expires"
        }
    );
    println!(
        "  signature verification: {}",
        record.signature_verification.as_str()
    );
    println!("Stored at {}", store.credentials_path().display());
    Ok(())
}

fn status() -> anyhow::Result<()> {
    let store = CredentialStore::default_location()?;
    let Some(record) = store.load()? else {
        println!("No ChatGPT credential stored. Sign in with `oxagent auth chatgpt login`.");
        return Ok(());
    };
    println!(
        "ChatGPT sign-in as {}.",
        record.email.as_deref().unwrap_or("<unknown account>")
    );
    println!(
        "  issuer: {}",
        record.issuer.as_deref().unwrap_or("<unknown issuer>")
    );
    println!("  client id: {}", record.client_id);
    println!("  scopes: {}", record.scopes.join(" "));
    println!(
        "  plan scope: {}",
        if record.has_plan_scope() {
            "present"
        } else {
            "missing"
        }
    );
    match record.access_token_expires_at() {
        Some(expires_at) => {
            println!(
                "  access token expires: {}",
                expires_at.format("%Y-%m-%d %H:%M:%S UTC")
            );
            println!(
                "  refresh: {}",
                if record.can_refresh() {
                    "available"
                } else {
                    "unavailable"
                }
            );
        }
        None => println!("  access token expiry: unknown"),
    }
    println!(
        "  signature verification: {}",
        record.signature_verification.as_str()
    );
    println!("Stored at {}", store.credentials_path().display());
    Ok(())
}

fn logout() -> anyhow::Result<()> {
    let store = CredentialStore::default_location()?;
    if store.delete()? {
        println!("ChatGPT credential removed.");
    } else {
        println!("No ChatGPT credential stored.");
    }
    Ok(())
}

/// Best-effort system-browser open. Printing the URL is the primary path;
/// a missing opener is not an error.
fn open_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = std::process::Command::new("open");
        command.arg(url);
        command
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(url);
        command
    };
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut command = std::process::Command::new("cmd");
        command.args(["/C", "start", url]);
        command
    };
    let _ = command.spawn();
}

#[cfg(test)]
mod tests {
    use super::issued_client_id;

    #[test]
    fn only_issued_client_ids_are_accepted_for_host_reuse() {
        assert_eq!(
            issued_client_id("oaiapp_abc-123").unwrap(),
            "oaiapp_abc-123"
        );
        for value in [
            "dynamic_agent_client",
            "oaiapp_",
            "oaiapp_abc def",
            "sk-test",
        ] {
            assert!(issued_client_id(value).is_err(), "accepted {value}");
        }
    }
}
