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
    begin, bind_callback, exchange, wait_for_callback, CredentialStore, PLAN_SCOPE,
};

#[derive(Subcommand, Debug)]
pub(crate) enum ChatGptAuthAction {
    /// Sign in with ChatGPT (opens the system browser; stores the credential)
    Login,
    /// Show the stored credential's account, scopes, and expiry (never tokens)
    Status,
    /// Remove the stored credential
    Logout,
}

pub(crate) async fn command_chatgpt_auth(action: ChatGptAuthAction) -> anyhow::Result<()> {
    match action {
        ChatGptAuthAction::Login => login().await,
        ChatGptAuthAction::Status => status(),
        ChatGptAuthAction::Logout => logout(),
    }
}

async fn login() -> anyhow::Result<()> {
    let store = CredentialStore::default_location()?;
    let existing = store.load()?;
    let (client_id, id_token_hint) = existing
        .as_ref()
        .map(|record| (Some(record.client_id.as_str()), record.id_token.as_deref()))
        .unwrap_or((None, None));

    let bound = bind_callback().await?;
    let redirect_uri = bound.redirect_uri;
    let request = begin(&redirect_uri, client_id, id_token_hint)?;
    println!("Sign in with ChatGPT — the browser should open; if it does not, visit:");
    println!("  {}", request.url);
    open_browser(&request.url);
    println!("Waiting for the callback on {redirect_uri} …");

    let params = wait_for_callback(bound.listener).await?;

    let client = reqwest::Client::new();
    let host_id = store.load_or_create_host_id()?;
    let record = exchange(&client, &request.pending, &params, &host_id).await?;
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
