//! Sign in with ChatGPT: the subscription-auth protocol and its credential
//! store.
//!
//! OxAgent's provider layer authenticates with a static secret reference
//! (`keyring:` / `env:` / `file:`), resolved once and cached for the provider's
//! lifetime. A ChatGPT-plan access token is neither static nor indefinitely
//! valid: it is issued by an OAuth authorization-code exchange with PKCE, lives
//! about an hour, and renews against a **rotating** refresh token. This module
//! owns that protocol and the credential record, so the provider layer can ask
//! one question — "give me a currently-valid bearer credential" — without
//! knowing any of it.
//!
//! The shape, for open-source clients:
//!
//! - a public client with no secret; a first registration sends
//!   [`DYNAMIC_CLIENT_ID`] and the callback returns the issued client id that
//!   every later sign-in reuses;
//! - PKCE S256 with a fresh `state` and `nonce` per attempt;
//! - a loopback redirect on `127.0.0.1` whose **path** is fixed
//!   ([`CALLBACK_PATH`]) — only the port may vary, and the exact URI must be
//!   presented to both the authorization request and the token exchange;
//! - the access token authorizes inference only against the Responses endpoint,
//!   with `store: false` and `stream: true`.
//!
//! **Single-writer contract.** A credential file has exactly one writer. The
//! refresh token rotates on every refresh, so two processes refreshing the same
//! record concurrently can invalidate each other. Writes here are atomic, but
//! serializing refreshes per credential is the caller's job — in OxAgent that
//! is the gateway's auth service, which owns the listener and therefore owns
//! the lifecycle.
//!
//! **The callback listener** lives here as transport plumbing
//! ([`bind_callback`] / [`wait_for_callback`]): one ephemeral loopback port
//! per sign-in, shared verbatim by every sign-in surface so the wire behavior
//! cannot drift. Hosting policy does not — the CLI parks a terminal on it,
//! the gateway parks a task; each surface owns its lifecycle. It is never a
//! route on the gateway's main listener, which may bind non-loopback.

mod claims;
mod credential_source;
mod flow;
mod jwks;
mod listener;
mod pkce;
mod refresh;
mod store;

pub use claims::{Audience, IdTokenClaims, SignatureVerification, ISSUER};
pub(crate) use credential_source::ChatGptCredentialSource;
pub use flow::{
    begin, check_declined, exchange, token_response_has_plan_scope, validate_redirect_uri,
    AuthorizationRequest, CallbackParams, ExchangeOutcome, PendingAuthorization, TokenResponse,
    AGENT_NAME_HINT, AUTHORIZE_ENDPOINT, CALLBACK_PATH, DYNAMIC_CLIENT_ID, PLAN_SCOPE, RESOURCE,
    SCOPE, TOKEN_ENDPOINT,
};
pub use listener::{bind_callback, wait_for_callback, BoundCallback, CALLBACK_WAIT_SECONDS};
pub use pkce::PkceAttempt;
pub use refresh::{is_unusable, merge_token, refresh, RefreshOutcome, UNUSABLE_REFRESH_CODES};
pub use store::{
    CredentialRecord, CredentialStore, SavedRegistration, DEFAULT_REFRESH_SKEW_SECONDS,
};

/// A response body shortened for an error message.
///
/// Token-endpoint failures are quoted into errors so an operator can see the
/// provider's own words; the cap keeps a proxy's HTML error page from filling a
/// run's error field.
pub(crate) fn summarize_body(body: &[u8]) -> String {
    refresh::body_preview(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_required_scope_set_lists_the_plan_scope_exactly_once() {
        // The plan scope is what authorizes using the subscription; a missing
        // or misspelled entry means a sign-in that cannot infer.
        let scopes: Vec<&str> = SCOPE.split_whitespace().collect();
        assert_eq!(scopes.iter().filter(|s| **s == PLAN_SCOPE).count(), 1);
        for required in [
            "openid",
            "profile",
            "email",
            "offline_access",
            "resource.invoke",
        ] {
            assert!(
                scopes.contains(&required),
                "missing required scope {required}"
            );
        }
    }

    #[test]
    fn the_callback_path_is_the_documented_one() {
        // The authorization server matches this path exactly; `/callback` is
        // not accepted as a substitute.
        assert_eq!(CALLBACK_PATH, "/auth/callback");
    }

    #[test]
    fn the_resource_is_the_public_api_root() {
        assert_eq!(RESOURCE, "https://api.openai.com/v1");
    }

    #[test]
    fn dynamic_registration_is_never_a_stored_client_id() {
        // Saving `dynamic_agent_client` as the connection's issued id is the
        // documented failure mode this constant exists to prevent.
        assert_eq!(DYNAMIC_CLIENT_ID, "dynamic_agent_client");
    }
}
