//! The authorization-code + PKCE flow: building the authorize URL, and
//! exchanging the returned code for a credential.
//!
//! Two rules from the flow's documentation are enforced here rather than left
//! to a caller, because both are silent-corruption bugs when missed:
//!
//! - The redirect URI must be loopback `127.0.0.1` with the path `/auth/callback`.
//!   `localhost` is explicitly not a substitute, and the same URI must be
//!   presented to both the authorization request and the token exchange.
//! - The callback's client id must be consistent with the attempt. A callback
//!   naming a *different* registration is rejected rather than replacing the
//!   one already associated with the account.

use chrono::Utc;
use reqwest::header::CONTENT_TYPE;
use serde::Deserialize;
use shared::error::{Error, Result};

use super::claims::SignatureVerification;
use super::pkce::PkceAttempt;
use super::store::CredentialRecord;

/// Authorization endpoint for the OSS dynamic-registration flow.
pub const AUTHORIZE_ENDPOINT: &str = "https://auth.openai.com/api/accounts/authorize";
/// Token endpoint: authorization-code exchange and refresh both land here.
pub const TOKEN_ENDPOINT: &str = "https://auth.openai.com/api/accounts/oauth/token";
/// The resource every token in this flow is scoped to.
pub const RESOURCE: &str = "https://api.openai.com/v1";
/// Fixed callback path. Only the port may vary between sign-ins.
pub const CALLBACK_PATH: &str = "/auth/callback";
/// The first-registration entrypoint, never an id to store or exchange with.
pub const DYNAMIC_CLIENT_ID: &str = "dynamic_agent_client";
/// The scope set the flow requires, in the order the documentation lists it.
pub const SCOPE: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
/// The one scope that authorizes spending the user's ChatGPT plan. A sign-in
/// without it authenticates the account but cannot use the subscription.
pub const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
/// Display metadata for the registration; the user may edit it before approving.
pub const AGENT_NAME_HINT: &str = "OxAgent";

/// Budget for a token-endpoint round trip. The exchange is a small form POST;
/// a minute is generous and keeps a wedged endpoint from parking a sign-in.
const TOKEN_REQUEST_TIMEOUT_SECONDS: u64 = 60;

/// A started sign-in: where to send the browser, and what must come back.
#[derive(Debug)]
pub struct AuthorizationRequest {
    /// The URL to open in the system browser.
    pub url: String,
    /// The values the callback must satisfy.
    pub pending: PendingAuthorization,
}

/// The state of one in-flight authorization attempt.
#[derive(Debug, Clone)]
pub struct PendingAuthorization {
    attempt: PkceAttempt,
    redirect_uri: String,
    client_id: String,
}

impl PendingAuthorization {
    /// The value the callback's `state` must equal.
    pub fn state(&self) -> &str {
        self.attempt.state()
    }

    /// The value the ID token's `nonce` must equal.
    pub fn nonce(&self) -> &str {
        self.attempt.nonce()
    }

    /// The redirect URI presented to the authorization request, which the token
    /// exchange must repeat byte-for-byte.
    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// The client id used for this attempt — the stored issued id on a
    /// returning sign-in, [`DYNAMIC_CLIENT_ID`] on a first registration.
    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    /// Whether this attempt is a first registration.
    pub fn is_registration(&self) -> bool {
        self.client_id == DYNAMIC_CLIENT_ID
    }

    /// Confirm the callback belongs to this attempt.
    pub(crate) fn validate_state(&self, returned: &str) -> Result<()> {
        self.attempt.validate_state(returned)
    }
}

/// The callback query parameters this module consumes.
#[derive(Debug, Clone, Default)]
pub struct CallbackParams {
    pub code: Option<String>,
    pub state: Option<String>,
    pub client_id: Option<String>,
    pub scope: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

/// Start a sign-in.
///
/// `existing_client_id` is the issued id from a previous registration for this
/// account; `None` starts a first registration. `id_token_hint` is the ID token
/// retained from that account's last successful sign-in — it identifies the
/// account so the flow can skip the account selector, and may be expired by the
/// time it is used.
pub fn begin(
    host_id: &str,
    redirect_uri: &str,
    existing_client_id: Option<&str>,
    id_token_hint: Option<&str>,
) -> Result<AuthorizationRequest> {
    validate_redirect_uri(redirect_uri)?;

    let attempt = PkceAttempt::generate();
    let is_registration = existing_client_id.is_none();
    let client_id = existing_client_id.unwrap_or(DYNAMIC_CLIENT_ID).to_string();

    let mut params: Vec<(&str, String)> = vec![
        ("client_id", client_id.clone()),
        ("ext_agent_host_id", host_id.to_string()),
        ("response_type", "code".to_string()),
        ("redirect_uri", redirect_uri.to_string()),
        ("scope", SCOPE.to_string()),
        ("resource", RESOURCE.to_string()),
        ("state", attempt.state().to_string()),
        ("nonce", attempt.nonce().to_string()),
        ("code_challenge_method", "S256".to_string()),
        ("code_challenge", attempt.challenge().to_string()),
    ];
    if is_registration {
        // Only on initial dynamic registration, and omitted from
        // reauthorization with an issued client id.
        params.push(("agent_name_hint", AGENT_NAME_HINT.to_string()));
    }
    if let Some(hint) = id_token_hint.filter(|hint| !hint.is_empty()) {
        params.push(("id_token_hint", hint.to_string()));
    }

    let query = params
        .iter()
        .map(|(key, value)| format!("{}={}", percent_encode(key), percent_encode(value)))
        .collect::<Vec<_>>()
        .join("&");

    Ok(AuthorizationRequest {
        url: format!("{AUTHORIZE_ENDPOINT}?{query}"),
        pending: PendingAuthorization {
            attempt,
            redirect_uri: redirect_uri.to_string(),
            client_id,
        },
    })
}

/// Reject a redirect URI the authorization server will not accept, before a
/// browser is opened and the attempt is burned.
pub fn validate_redirect_uri(uri: &str) -> Result<()> {
    let reject = |reason: &str| {
        Err(Error::Config(format!(
            "ChatGPT sign-in redirect URI '{uri}' is not usable: {reason}"
        )))
    };

    let Some(rest) = uri.strip_prefix("http://") else {
        return reject("the scheme must be http on loopback");
    };
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, ""),
    };
    if authority == "localhost" || authority.starts_with("localhost:") {
        return reject("'localhost' is not accepted; use the loopback address 127.0.0.1");
    }
    let Some(port) = authority.strip_prefix("127.0.0.1:") else {
        return reject("the host must be 127.0.0.1 and a port must be given");
    };
    match port.parse::<u16>() {
        Ok(0) => return reject("the port must not be 0"),
        Ok(_) => {}
        Err(_) => return reject("the port is not a number"),
    }
    if path != CALLBACK_PATH {
        // The path is fixed across sign-ins; only the port may vary.
        return reject(&format!("the path must be {CALLBACK_PATH}"));
    }
    Ok(())
}

/// The token endpoint's response.
#[derive(Debug, Clone, Deserialize)]
pub struct TokenResponse {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub id_token: Option<String>,
    #[serde(default)]
    pub token_type: Option<String>,
    #[serde(default)]
    pub expires_in: Option<u64>,
    /// Space-separated granted scopes.
    #[serde(default)]
    pub scope: Option<String>,
}

impl TokenResponse {
    fn scopes(&self) -> Vec<String> {
        self.scope
            .as_deref()
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_string)
            .collect()
    }
}

pub enum ExchangeOutcome {
    Connected(Box<CredentialRecord>),
    /// Retry authorization with fresh PKCE. Never reuse the rejected code.
    Reauthorize {
        client_id: String,
    },
}

/// Exchange an authorization code for a credential.
///
/// Validation is all-or-nothing: a declined consent, a mismatched `state`, an
/// inconsistent client id, an unverifiable ID token, or a failed exchange each
/// return `Err`, and no credential is produced. The caller persists the
/// returned record with [`super::store::CredentialStore::save`].
pub async fn exchange(
    client: &reqwest::Client,
    pending: &PendingAuthorization,
    params: &CallbackParams,
    host_id: &str,
) -> Result<ExchangeOutcome> {
    check_declined(params)?;
    pending.validate_state(params.state.as_deref().unwrap_or_default())?;

    let code = params
        .code
        .as_deref()
        .filter(|code| !code.is_empty())
        .ok_or_else(|| {
            Error::Config("ChatGPT sign-in callback carried no authorization code".to_string())
        })?;

    // A first registration is completed by the callback's issued client id; an
    // issued id that contradicts an existing registration is refused.
    let client_id = match (pending.is_registration(), params.client_id.as_deref()) {
        (true, Some(issued)) if !issued.is_empty() && issued != DYNAMIC_CLIENT_ID => {
            issued.to_string()
        }
        (true, _) => {
            return Err(Error::Config(
                "ChatGPT registration returned no issued client id; treat the \
                 registration as incomplete and sign in again"
                    .to_string(),
            ))
        }
        (false, Some(issued)) if !issued.is_empty() && issued != pending.client_id => {
            return Err(Error::Config(
                "ChatGPT sign-in callback named a different client registration than the \
                 pending attempt; refusing to replace it"
                    .to_string(),
            ))
        }
        (false, _) => pending.client_id.clone(),
    };

    let form = form_body(&[
        ("grant_type", "authorization_code"),
        ("client_id", client_id.as_str()),
        ("code", code),
        ("code_verifier", pending.attempt.verifier()),
        ("redirect_uri", pending.redirect_uri.as_str()),
        ("resource", RESOURCE),
    ]);

    let response = client
        .post(TOKEN_ENDPOINT)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .timeout(std::time::Duration::from_secs(
            TOKEN_REQUEST_TIMEOUT_SECONDS,
        ))
        .body(form)
        .send()
        .await
        .map_err(|error| {
            Error::Llm(format!("ChatGPT token exchange could not be sent: {error}"))
        })?;

    let status = response.status();
    let body = response
        .bytes()
        .await
        .map_err(|error| Error::Llm(format!("ChatGPT token exchange response failed: {error}")))?;
    if status == reqwest::StatusCode::BAD_REQUEST
        && super::refresh::extract_error_code(&body).as_deref() == Some("invalid_grant")
    {
        return Ok(ExchangeOutcome::Reauthorize { client_id });
    }
    if !status.is_success() {
        return Err(Error::Llm(format!(
            "ChatGPT token exchange was refused with HTTP {status}: {}",
            super::summarize_body(&body)
        )));
    }

    let token: TokenResponse = serde_json::from_slice(&body).map_err(|error| {
        Error::Llm(format!(
            "ChatGPT token exchange returned a body that is not a token response: {error}"
        ))
    })?;

    // The ID token is the only statement of *who* authorized, so nothing about
    // it is taken on faith: the signature is verified against the issuer's
    // published JWKS, and the claim checks — issuer, audience, expiry, nonce —
    // run before the credential is built.
    let id_token = token.id_token.as_deref().filter(|value| !value.is_empty());
    let (subject, email, issuer) = match id_token {
        Some(token) => {
            let jwks = super::jwks::fetch_jwks(client).await?;
            let claims = super::jwks::verify_and_decode(token, &jwks)?;
            claims.validate(&client_id, pending.attempt.nonce(), Utc::now())?;
            (claims.sub, claims.email, claims.iss)
        }
        None => {
            return Err(Error::Config(
                "ChatGPT token exchange returned no ID token; the account cannot be \
                 identified and the credential is not stored"
                    .to_string(),
            ))
        }
    };

    let mut scopes = token.scopes();
    if scopes.is_empty() {
        // The callback echoes the granted scopes when the token response omits
        // them; either is authoritative over the requested set.
        scopes = params
            .scope
            .as_deref()
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_string)
            .collect();
    }

    Ok(ExchangeOutcome::Connected(Box::new(CredentialRecord {
        email,
        issuer,
        subject,
        client_id,
        ext_agent_host_id: host_id.to_string(),
        id_token: token.id_token.clone(),
        access_token: token.access_token,
        refresh_token: token.refresh_token.clone(),
        token_type: token.token_type,
        expires_in: token.expires_in,
        scopes,
        saved_at: Utc::now(),
        signature_verification: SignatureVerification::Verified,
    })))
}

/// A declined or failed authorization. Checked before anything else: a consent
/// refusal carries no code, and the attempt must be abandoned rather than
/// exchanged.
pub fn check_declined(params: &CallbackParams) -> Result<()> {
    let Some(error) = params.error.as_deref().filter(|value| !value.is_empty()) else {
        return Ok(());
    };
    let description = params
        .error_description
        .as_deref()
        .filter(|value| !value.is_empty())
        .unwrap_or("");
    if error == "access_denied" {
        return Err(Error::Config(format!(
            "ChatGPT sign-in was declined.{}{}",
            if description.is_empty() { "" } else { " " },
            description
        )));
    }
    Err(Error::Config(format!(
        "ChatGPT sign-in failed: {error}{}{}",
        if description.is_empty() { "" } else { ": " },
        description
    )))
}

/// Build an `application/x-www-form-urlencoded` body.
///
/// Hand-built rather than delegated to a serializer so the exact bytes are
/// assertable in a test, and so the encoding rule matches [`percent_encode`].
fn form_body(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", percent_encode(key), percent_encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// The `refresh_token` grant body.
///
/// No client secret is involved, and because the refresh token rotates, a
/// successful call consumes the one presented here.
pub(crate) fn refresh_form(client_id: &str, refresh_token: &str) -> String {
    form_body(&[
        ("grant_type", "refresh_token"),
        ("client_id", client_id),
        ("refresh_token", refresh_token),
        ("resource", RESOURCE),
    ])
}

/// Percent-encode everything outside RFC 3986's unreserved set.
///
/// The values here are ASCII by construction (endpoints, scopes, a client id,
/// a code), so byte-wise encoding is sufficient and avoids a URL-encoding
/// dependency.
fn percent_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                encoded.push(byte as char)
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

/// Whether a token response body carries the plan scope in its `scope` field.
/// Exposed for callers that need to answer the question without a full
/// credential (a status surface reading a raw response in a test).
pub fn token_response_has_plan_scope(token: &TokenResponse) -> bool {
    token.scopes().iter().any(|scope| scope == PLAN_SCOPE)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD_REDIRECT: &str = "http://127.0.0.1:5000/auth/callback";

    #[test]
    fn a_loopback_redirect_is_accepted_and_the_path_is_required_to_match() {
        assert!(validate_redirect_uri(GOOD_REDIRECT).is_ok());
        // Only the port may vary.
        assert!(validate_redirect_uri("http://127.0.0.1:51234/auth/callback").is_ok());
        // `/callback` does not match `/auth/callback`.
        assert!(validate_redirect_uri("http://127.0.0.1:5000/callback").is_err());
        assert!(validate_redirect_uri("http://127.0.0.1:5000/auth/callback/").is_err());
    }

    #[test]
    fn localhost_and_other_hosts_are_refused() {
        assert!(validate_redirect_uri("http://localhost:5000/auth/callback").is_err());
        assert!(validate_redirect_uri("http://0.0.0.0:5000/auth/callback").is_err());
        assert!(validate_redirect_uri("http://example.com/auth/callback").is_err());
        assert!(validate_redirect_uri("https://127.0.0.1:5000/auth/callback").is_err());
    }

    #[test]
    fn a_missing_or_nonsensical_port_is_refused() {
        assert!(validate_redirect_uri("http://127.0.0.1/auth/callback").is_err());
        assert!(validate_redirect_uri("http://127.0.0.1:/auth/callback").is_err());
        assert!(validate_redirect_uri("http://127.0.0.1:notaport/auth/callback").is_err());
        assert!(validate_redirect_uri("http://127.0.0.1:0/auth/callback").is_err());
    }

    #[test]
    fn a_first_registration_asks_for_dynamic_registration_and_names_the_agent() {
        let request = begin("urn:uuid:test", GOOD_REDIRECT, None, None).unwrap();
        assert!(request.url.contains("ext_agent_host_id=urn%3Auuid%3Atest"));
        assert!(request.pending.is_registration());
        assert_eq!(request.pending.client_id(), DYNAMIC_CLIENT_ID);
        assert!(request.url.contains("client_id=dynamic_agent_client"));
        assert!(request.url.contains("agent_name_hint=OxAgent"));
    }

    #[test]
    fn a_returning_sign_in_reuses_the_issued_id_and_omits_the_agent_hint() {
        // The hint is registration metadata; re-sending it on reauthorization is
        // wrong per the flow's parameter table.
        let request = begin(
            "urn:uuid:test",
            GOOD_REDIRECT,
            Some("oaiapp_existing"),
            None,
        )
        .unwrap();
        assert!(request.url.contains("ext_agent_host_id=urn%3Auuid%3Atest"));
        assert!(!request.pending.is_registration());
        assert_eq!(request.pending.client_id(), "oaiapp_existing");
        assert!(!request.url.contains("agent_name_hint"));
        assert!(request.url.contains("client_id=oaiapp_existing"));
    }

    #[test]
    fn the_authorize_url_carries_every_required_parameter() {
        let request = begin("urn:uuid:test", GOOD_REDIRECT, None, None).unwrap();
        for expected in [
            "response_type=code",
            "code_challenge_method=S256",
            "resource=https%3A%2F%2Fapi.openai.com%2Fv1",
            "scope=openid%20profile%20email%20offline_access%20resource.invoke%20chatgpt.tokens.use.direct",
        ] {
            assert!(
                request.url.contains(expected),
                "missing {expected} in {}",
                request.url
            );
        }
        // The exact redirect must be presented, percent-encoded, for the
        // exchange to repeat it byte-for-byte.
        assert!(request
            .url
            .contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A5000%2Fauth%2Fcallback"));
        assert!(request.url.starts_with(AUTHORIZE_ENDPOINT));
        assert!(request
            .url
            .contains(&format!("state={}", request.pending.state())));
        assert!(request
            .url
            .contains(&format!("nonce={}", request.pending.nonce())));
    }

    #[test]
    fn an_id_token_hint_is_forwarded_when_supplied() {
        let request = begin(
            "urn:uuid:test",
            GOOD_REDIRECT,
            Some("oaiapp_existing"),
            Some("hint.jwt.value"),
        )
        .unwrap();
        assert!(request.url.contains("id_token_hint=hint.jwt.value"));
        // An empty hint is a caller that cleared it, not a value to send.
        let request = begin(
            "urn:uuid:test",
            GOOD_REDIRECT,
            Some("oaiapp_existing"),
            Some(""),
        )
        .unwrap();
        assert!(!request.url.contains("id_token_hint"));
    }

    #[test]
    fn the_wire_carries_a_pkce_challenge_and_never_the_verifier() {
        // The verifier is presented only to the token endpoint; putting it in
        // the authorization URL would defeat PKCE.
        let request = begin("urn:uuid:test", GOOD_REDIRECT, None, None).unwrap();
        let challenge = request
            .url
            .split("code_challenge=")
            .nth(1)
            .unwrap()
            .split('&')
            .next()
            .unwrap();
        assert_eq!(challenge.len(), 43, "an S256 challenge is a 32-byte digest");
        assert!(
            challenge
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)),
            "challenge left the base64url alphabet: {challenge}"
        );
        assert!(!request.url.contains("code_verifier"));
    }

    #[test]
    fn the_refresh_form_is_the_documented_grant() {
        let body = refresh_form("oaiapp_abc", "rotating-token");
        assert!(body.starts_with("grant_type=refresh_token"));
        assert!(body.contains("client_id=oaiapp_abc"));
        assert!(body.contains(&format!("resource={}", percent_encode(RESOURCE))));
        assert!(!body.contains("client_secret"));
    }

    #[test]
    fn percent_encoding_escapes_everything_reserved() {
        assert_eq!(percent_encode("abcXYZ019-._~"), "abcXYZ019-._~");
        assert_eq!(percent_encode("a b"), "a%20b");
        assert_eq!(
            percent_encode("https://api.openai.com/v1"),
            "https%3A%2F%2Fapi.openai.com%2Fv1"
        );
        assert_eq!(percent_encode("a+b&c=d"), "a%2Bb%26c%3Dd");
        assert_eq!(percent_encode("%"), "%25");
    }

    #[test]
    fn the_exchange_form_body_matches_the_documented_grant() {
        let body = form_body(&[
            ("grant_type", "authorization_code"),
            ("code", "the-code"),
            ("resource", RESOURCE),
        ]);
        assert_eq!(
            body,
            "grant_type=authorization_code&code=the-code&resource=https%3A%2F%2Fapi.openai.com%2Fv1"
        );
        assert!(!body.contains("client_secret"));
    }

    #[test]
    fn a_mismatched_state_is_refused_before_any_exchange() {
        let request = begin("urn:uuid:test", GOOD_REDIRECT, None, None).unwrap();
        assert!(request.pending.validate_state("wrong").is_err());
        assert!(request
            .pending
            .validate_state(request.pending.state())
            .is_ok());
    }

    #[test]
    fn a_declined_consent_reports_rather_than_looking_like_a_missing_code() {
        let params = CallbackParams {
            error: Some("access_denied".to_string()),
            error_description: Some("user declined".to_string()),
            ..Default::default()
        };
        let error = check_declined(&params).unwrap_err().to_string();
        assert!(error.contains("declined"), "{error}");
    }

    #[test]
    fn a_non_denial_callback_error_names_the_code() {
        let params = CallbackParams {
            error: Some("invalid_request".to_string()),
            ..Default::default()
        };
        let error = check_declined(&params).unwrap_err().to_string();
        assert!(error.contains("invalid_request"), "{error}");
    }

    #[test]
    fn an_absent_error_is_not_an_error() {
        assert!(check_declined(&CallbackParams::default()).is_ok());
        assert!(check_declined(&CallbackParams {
            code: Some("c".to_string()),
            ..Default::default()
        })
        .is_ok());
    }

    #[test]
    fn a_token_response_plan_scope_is_detectable() {
        let with_plan = TokenResponse {
            access_token: "a".to_string(),
            refresh_token: None,
            id_token: None,
            token_type: None,
            expires_in: None,
            scope: Some(format!("openid {PLAN_SCOPE} offline_access")),
        };
        assert!(token_response_has_plan_scope(&with_plan));

        let without_plan = TokenResponse {
            scope: Some("openid profile".to_string()),
            ..with_plan.clone()
        };
        assert!(!token_response_has_plan_scope(&without_plan));
    }
}
