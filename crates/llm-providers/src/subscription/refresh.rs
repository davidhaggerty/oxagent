//! Refreshing an access token, and telling "try again" apart from "this token
//! set is dead".
//!
//! The distinction is the whole point of this module. The refresh token
//! **rotates on every refresh**, so a refresh token that is presented twice is
//! invalidated rather than merely rejected, and a caller that retries a
//! terminal refresh failure burns the credential. Every error the flow's
//! documentation names as unusable is classified as [`RefreshOutcome::Unusable`]
//! and never retried; everything else is returned as an error the caller may
//! retry within its own budget.

use chrono::Utc;
use reqwest::header::CONTENT_TYPE;
use shared::error::{Error, Result};

use super::flow::{TokenResponse, TOKEN_ENDPOINT};
use super::store::{CredentialRecord, CredentialStore};

/// Refresh error codes that mean the stored token set cannot be used again and
/// the operator must sign in afresh. Retrying any of these is wrong: the
/// refresh token is either already invalidated or already consumed.
pub const UNUSABLE_REFRESH_CODES: &[&str] = &[
    "invalid_grant",
    "invalid_refresh_token",
    "token_expired",
    "refresh_token_expired",
    "refresh_token_invalidated",
    "refresh_token_reused",
];

/// How much of an error body is quoted into an error message. The token
/// endpoint's bodies are short; the cap keeps a proxy's HTML error page from
/// filling a run's error field.
const BODY_PREVIEW_CHARS: usize = 512;

/// Budget for a refresh round trip.
const REFRESH_REQUEST_TIMEOUT_SECONDS: u64 = 60;

/// The result of an attempted refresh.
#[derive(Debug)]
pub enum RefreshOutcome {
    /// A new credential, already persisted.
    Refreshed(Box<CredentialRecord>),
    /// The stored token set is unusable; the operator must sign in again. The
    /// stored credential is left in place — a sign-in that fails for a
    /// transient reason must not also destroy the evidence of what was stored.
    Unusable {
        /// The machine-readable code from the token endpoint.
        code: String,
    },
}

/// Refresh `existing` and persist the result.
pub async fn refresh(
    client: &reqwest::Client,
    store: &CredentialStore,
    existing: &CredentialRecord,
) -> Result<RefreshOutcome> {
    refresh_at(client, store, existing, TOKEN_ENDPOINT).await
}

/// [`refresh`] against an explicit endpoint — the seam that lets tests point
/// the rotation at a local server and count the requests it receives.
#[doc(hidden)]
pub(crate) async fn refresh_at(
    client: &reqwest::Client,
    store: &CredentialStore,
    existing: &CredentialRecord,
    token_endpoint: &str,
) -> Result<RefreshOutcome> {
    let Some(refresh_token) = existing
        .refresh_token
        .as_deref()
        .filter(|token| !token.is_empty())
    else {
        return Err(Error::Config(
            "the stored ChatGPT credential has no refresh token; sign in again".to_string(),
        ));
    };

    let form = super::flow::refresh_form(&existing.client_id, refresh_token);
    let response = client
        .post(token_endpoint)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .timeout(std::time::Duration::from_secs(
            REFRESH_REQUEST_TIMEOUT_SECONDS,
        ))
        .body(form)
        .send()
        .await
        .map_err(|error| Error::Llm(format!("ChatGPT token refresh could not be sent: {error}")))?;

    let status = response.status();
    let body = response
        .bytes()
        .await
        .map_err(|error| Error::Llm(format!("ChatGPT token refresh response failed: {error}")))?;

    if !status.is_success() {
        if let Some(code) = extract_error_code(&body) {
            if UNUSABLE_REFRESH_CODES.contains(&code.as_str()) {
                return Ok(RefreshOutcome::Unusable { code });
            }
            return Err(Error::Llm(format!(
                "ChatGPT token refresh was refused with HTTP {status} ({code}): {}",
                super::summarize_body(&body)
            )));
        }
        return Err(Error::Llm(format!(
            "ChatGPT token refresh was refused with HTTP {status}: {}",
            super::summarize_body(&body)
        )));
    }

    let token: TokenResponse = serde_json::from_slice(&body).map_err(|error| {
        Error::Llm(format!(
            "ChatGPT token refresh returned a body that is not a token response: {error}"
        ))
    })?;

    let refreshed = merge_token(existing, token);
    store.save(&refreshed)?;
    Ok(RefreshOutcome::Refreshed(Box::new(refreshed)))
}

/// Fold a refresh response into the stored record.
///
/// The access token, its lifetime, the granted scopes, and the **rotating**
/// refresh token are replaced together: keeping an old refresh token alongside
/// a new access token is what makes the next refresh fail with
/// `refresh_token_reused`.
pub fn merge_token(existing: &CredentialRecord, token: TokenResponse) -> CredentialRecord {
    let scopes = token
        .scope
        .as_deref()
        .map(|scope| {
            scope
                .split_whitespace()
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .filter(|scopes: &Vec<String>| !scopes.is_empty())
        .unwrap_or_else(|| existing.scopes.clone());

    CredentialRecord {
        // Identity does not change across a refresh; a differing claim would
        // mean the refresh answered for a different account.
        email: existing.email.clone(),
        issuer: existing.issuer.clone(),
        subject: existing.subject.clone(),
        client_id: existing.client_id.clone(),
        ext_agent_host_id: existing.ext_agent_host_id.clone(),
        id_token: token.id_token.or_else(|| existing.id_token.clone()),
        access_token: token.access_token,
        refresh_token: token
            .refresh_token
            .or_else(|| existing.refresh_token.clone()),
        token_type: token.token_type.or_else(|| existing.token_type.clone()),
        expires_in: token.expires_in.or(existing.expires_in),
        scopes,
        saved_at: Utc::now(),
        signature_verification: existing.signature_verification,
    }
}

/// Read the machine-readable error code out of a token-endpoint error body.
///
/// OAuth's shape is `{"error": "invalid_grant"}`; a gateway in front of it may
/// instead answer with the Responses error object, `{"error": {"code": …}}`.
/// Both are accepted so the classification does not depend on which layer
/// answered.
pub(super) fn extract_error_code(body: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let error = value.get("error")?;
    if let Some(code) = error.as_str() {
        return Some(code.to_string());
    }
    error
        .get("code")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

/// Whether a code means the token set must be replaced by a new sign-in.
pub fn is_unusable(code: &str) -> bool {
    UNUSABLE_REFRESH_CODES.contains(&code)
}

/// Cap a body for inclusion in an error message.
pub(crate) fn body_preview(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let trimmed = text.trim();
    if trimmed.chars().count() <= BODY_PREVIEW_CHARS {
        return trimmed.to_string();
    }
    let head: String = trimmed.chars().take(BODY_PREVIEW_CHARS).collect();
    format!("{head}…")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subscription::claims::SignatureVerification;
    use crate::subscription::flow::PLAN_SCOPE;

    fn existing() -> CredentialRecord {
        CredentialRecord {
            email: Some("operator@example.com".to_string()),
            issuer: Some(crate::subscription::claims::ISSUER.to_string()),
            subject: Some("user-123".to_string()),
            client_id: "oaiapp_abc".to_string(),
            ext_agent_host_id: "urn:uuid:host".to_string(),
            id_token: Some("old.id.token".to_string()),
            access_token: "old-access".to_string(),
            refresh_token: Some("old-refresh".to_string()),
            token_type: Some("Bearer".to_string()),
            expires_in: Some(3600),
            scopes: vec![PLAN_SCOPE.to_string(), "openid".to_string()],
            saved_at: Utc::now(),
            signature_verification: SignatureVerification::NotPerformed,
        }
    }

    fn response() -> TokenResponse {
        TokenResponse {
            access_token: "new-access".to_string(),
            refresh_token: Some("new-refresh".to_string()),
            id_token: None,
            token_type: Some("Bearer".to_string()),
            expires_in: Some(3600),
            scope: Some(format!("openid {PLAN_SCOPE} offline_access")),
        }
    }

    #[test]
    fn a_refresh_replaces_the_rotated_refresh_token_too() {
        // Keeping the old refresh token beside the new access token is what
        // makes the *next* refresh fail with `refresh_token_reused`.
        let merged = merge_token(&existing(), response());
        assert_eq!(merged.access_token, "new-access");
        assert_eq!(merged.refresh_token.as_deref(), Some("new-refresh"));
        assert_eq!(merged.scopes, vec!["openid", PLAN_SCOPE, "offline_access"]);
        assert_eq!(merged.saved_at.timestamp(), Utc::now().timestamp());
    }

    #[test]
    fn identity_survives_a_refresh_untouched() {
        let before = existing();
        let merged = merge_token(&before, response());
        assert_eq!(merged.email, before.email);
        assert_eq!(merged.subject, before.subject);
        assert_eq!(merged.client_id, before.client_id);
        assert_eq!(merged.ext_agent_host_id, before.ext_agent_host_id);
    }

    #[test]
    fn a_refresh_that_omits_id_token_and_lifetime_keeps_the_stored_ones() {
        let mut sparse = response();
        sparse.id_token = None;
        sparse.expires_in = None;
        sparse.refresh_token = None;
        sparse.scope = None;
        let merged = merge_token(&existing(), sparse);
        assert_eq!(merged.id_token.as_deref(), Some("old.id.token"));
        assert_eq!(merged.expires_in, Some(3600));
        // A response that rotated nothing keeps the working refresh token
        // rather than dropping it.
        assert_eq!(merged.refresh_token.as_deref(), Some("old-refresh"));
        assert!(merged.has_plan_scope());
    }

    #[test]
    fn every_documented_unusable_code_is_recognized() {
        for code in UNUSABLE_REFRESH_CODES {
            assert!(is_unusable(code), "{code} should be unusable");
        }
        // A transient failure must NOT be classified as unusable, or a
        // restartable outage would become a forced re-sign-in.
        for code in ["server_error", "temporarily_unavailable", "invalid_client"] {
            assert!(!is_unusable(code), "{code} should be retriable");
        }
    }

    #[test]
    fn an_oauth_shaped_error_body_yields_its_code() {
        assert_eq!(
            extract_error_code(br#"{"error":"invalid_grant"}"#).as_deref(),
            Some("invalid_grant")
        );
    }

    #[test]
    fn a_responses_shaped_error_body_yields_its_code() {
        assert_eq!(
            extract_error_code(br#"{"error":{"code":"refresh_token_reused"}}"#).as_deref(),
            Some("refresh_token_reused")
        );
    }

    #[test]
    fn a_body_without_a_usable_code_yields_none() {
        assert_eq!(extract_error_code(b""), None);
        assert_eq!(extract_error_code(b"<html>502</html>"), None);
        assert_eq!(extract_error_code(br#"{"detail":"nope"}"#), None);
    }

    #[test]
    fn a_preview_is_capped() {
        let long = vec![b'x'; BODY_PREVIEW_CHARS + 100];
        let preview = body_preview(&long);
        assert!(preview.ends_with('…'));
        assert_eq!(preview.chars().count(), BODY_PREVIEW_CHARS + 1);
        assert_eq!(body_preview(b"  short  "), "short");
    }
}
