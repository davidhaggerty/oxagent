//! The provider-facing credential source for a stored ChatGPT sign-in.
//!
//! This is the join between the two halves of the feature: the subscription
//! module owns the credential file and the refresh protocol, the provider owns
//! the request, and this adapter answers the one question the provider asks —
//! "give me a currently-valid token" — without either half knowing the other's
//! internals.

use std::sync::Arc;

use shared::error::{Error, Result};

use super::refresh::RefreshOutcome;
use super::store::{CredentialStore, DEFAULT_REFRESH_SKEW_SECONDS};
use crate::openai::RotatingCredential;

/// Reads the stored ChatGPT credential, refreshing it when it is near expiry.
pub(crate) struct ChatGptCredentialSource {
    store: CredentialStore,
    client: reqwest::Client,
    /// Serializes the load → refresh → save critical section. The refresh
    /// token **rotates on every use**, so two concurrent refreshes present
    /// the same token twice and the server answers the second with
    /// `refresh_token_reused` — invalidating the whole (freshly rotated) set
    /// and forcing a fresh sign-in. Every scoped clone shares one lock.
    refresh_lock: tokio::sync::Mutex<()>,
    /// The token endpoint refresh posts to. Production resolves this to the
    /// flow's constant; tests pin a local server to observe the rotation.
    token_endpoint: String,
}

impl ChatGptCredentialSource {
    /// The client is supplied by the caller so it carries the crate's
    /// provider-client policy — the proxy opt-in is decided in one place.
    pub(crate) fn with_client(store: CredentialStore, client: reqwest::Client) -> Self {
        Self::with_client_and_endpoint(store, client, super::flow::TOKEN_ENDPOINT.to_string())
    }

    /// [`Self::with_client`] against an explicit token endpoint — the seam
    /// that lets tests count the rotations a concurrency race actually sends.
    #[doc(hidden)]
    pub(crate) fn with_client_and_endpoint(
        store: CredentialStore,
        client: reqwest::Client,
        token_endpoint: String,
    ) -> Self {
        Self {
            store,
            client,
            refresh_lock: tokio::sync::Mutex::new(()),
            token_endpoint,
        }
    }

    /// The source as a provider consumes it: shared, so every scoped clone of
    /// the provider reaches the same credential and the same refresh.
    pub(crate) fn shared(
        store: CredentialStore,
        client: reqwest::Client,
    ) -> Arc<dyn RotatingCredential> {
        Arc::new(Self::with_client(store, client))
    }
}

#[async_trait::async_trait]
impl RotatingCredential for ChatGptCredentialSource {
    async fn access_token(&self) -> Result<String> {
        let Some(record) = self.store.load()? else {
            return Err(Error::Config(format!(
                "no ChatGPT sign-in is stored at {}; sign in before using this profile",
                self.store.credentials_path().display()
            )));
        };

        // Checked before anything else: a token without the plan permission
        // authenticates the account but cannot use the subscription, so the
        // request would be refused rather than served. Naming the scope is what
        // makes the fix ("accept the plan consent") obvious.
        if !record.has_plan_scope() {
            return Err(Error::Config(format!(
                "the stored ChatGPT sign-in was not granted {}; sign in again and \
                 accept the plan-usage consent, or configure an API key instead",
                super::flow::PLAN_SCOPE
            )));
        }

        if !record.needs_refresh(DEFAULT_REFRESH_SKEW_SECONDS) {
            return Ok(record.access_token);
        }

        if !record.can_refresh() {
            return Err(Error::Config(
                "the stored ChatGPT credential has expired and carries no refresh token; \
                 sign in again"
                    .to_string(),
            ));
        }

        // The critical section starts here, before the network call: a second
        // caller entering while the first's refresh is in flight must not
        // re-present the refresh token the first call is about to consume.
        let _guard = self.refresh_lock.lock().await;
        // Reload under the lock: a concurrent caller may have rotated the
        // record while this one awaited — its fresh access token is this
        // caller's answer too, and skipping the second network refresh is
        // what keeps the rotation single-use. An absent record means the
        // operator signed out mid-wait; a refresh must not resurrect it.
        let Some(record) = self.store.load()? else {
            return Err(Error::Config(format!(
                "no ChatGPT sign-in is stored at {}; sign in before using this profile",
                self.store.credentials_path().display()
            )));
        };
        if !record.needs_refresh(DEFAULT_REFRESH_SKEW_SECONDS) {
            return Ok(record.access_token);
        }

        match super::refresh::refresh_at(&self.client, &self.store, &record, &self.token_endpoint)
            .await?
        {
            // The refresh token rotated, so the store now holds the pair the
            // *next* request needs.
            RefreshOutcome::Refreshed(updated) => Ok(updated.access_token),
            RefreshOutcome::Unusable { code } => Err(Error::Config(format!(
                "the stored ChatGPT credential is no longer usable ({code}); sign in again"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subscription::claims::SignatureVerification;
    use chrono::{Duration, Utc};

    fn store_with(
        scopes: Vec<&str>,
        saved_ago_minutes: i64,
        refresh_token: Option<&str>,
    ) -> (tempfile::TempDir, CredentialStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = CredentialStore::at(dir.path());
        store
            .save(&super::super::store::CredentialRecord {
                email: Some("operator@example.com".to_string()),
                issuer: Some(super::super::claims::ISSUER.to_string()),
                subject: Some("user-123".to_string()),
                client_id: "oaiapp_abc".to_string(),
                ext_agent_host_id: "urn:uuid:host".to_string(),
                id_token: Some("a.b.c".to_string()),
                access_token: "the-access-token".to_string(),
                refresh_token: refresh_token.map(str::to_string),
                token_type: Some("Bearer".to_string()),
                expires_in: Some(3600),
                scopes: scopes.into_iter().map(str::to_string).collect(),
                saved_at: Utc::now() - Duration::minutes(saved_ago_minutes),
                signature_verification: SignatureVerification::NotPerformed,
            })
            .unwrap();
        (dir, store)
    }

    fn source(store: CredentialStore) -> ChatGptCredentialSource {
        // No request is issued on these branches, so the client is inert.
        ChatGptCredentialSource::with_client(store, reqwest::Client::new())
    }

    #[tokio::test]
    async fn a_fresh_credential_is_returned_without_a_refresh() {
        let (_dir, store) = store_with(vec![super::super::flow::PLAN_SCOPE], 1, Some("refresh"));
        let token = source(store)
            .access_token()
            .await
            .expect("a fresh credential should serve");
        assert_eq!(token, "the-access-token");
    }

    #[tokio::test]
    async fn an_absent_credential_names_signing_in_as_the_fix() {
        let dir = tempfile::tempdir().unwrap();
        let error = source(CredentialStore::at(dir.path()))
            .access_token()
            .await
            .expect_err("no credential means no token");
        let message = error.to_string();
        assert!(message.contains("sign in"), "{message}");
    }

    #[tokio::test]
    async fn a_sign_in_without_the_plan_scope_is_refused_and_names_the_scope() {
        // The token is valid; it just cannot spend the plan. Saying which
        // permission is missing is what makes the remedy actionable.
        let (_dir, store) = store_with(vec!["openid", "offline_access"], 1, Some("refresh"));
        let error = source(store)
            .access_token()
            .await
            .expect_err("a token without the plan permission cannot serve");
        assert!(
            error.to_string().contains("chatgpt.tokens.use.direct"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn an_expired_credential_without_a_refresh_token_reports_that() {
        let (_dir, store) = store_with(vec![super::super::flow::PLAN_SCOPE], 2 * 24 * 60, None);
        let error = source(store)
            .access_token()
            .await
            .expect_err("an expired credential cannot serve");
        let message = error.to_string();
        assert!(message.contains("refresh token"), "{message}");
    }

    #[tokio::test]
    async fn concurrent_callers_share_one_rotation() {
        // Two callers whose record is inside the refresh skew must produce
        // exactly one token-endpoint rotation: the first rotates under the
        // lock, the second re-reads the rotated record and serves its access
        // token. Without the lock each caller presents the same single-use
        // refresh token and the server invalidates the whole set.
        use std::sync::atomic::{AtomicU32, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = std::sync::Arc::new(AtomicU32::new(0));
        tokio::spawn({
            let requests = requests.clone();
            async move {
                // Bounded accepts: a lock regression sends a second request
                // here, and the count assertion below names it.
                for _ in 0..4 {
                    let Ok((mut socket, _)) = listener.accept().await else {
                        return;
                    };
                    let mut buf = [0u8; 4096];
                    let _ = tokio::time::timeout(
                        std::time::Duration::from_millis(500),
                        socket.read(&mut buf),
                    )
                    .await;
                    requests.fetch_add(1, Ordering::SeqCst);
                    let response = concat!(
                        "HTTP/1.1 200 OK\r\n",
                        "Content-Type: application/json\r\n",
                        "Connection: close\r\n",
                        "\r\n",
                        r#"{"access_token":"fresh-access","refresh_token":"rotated-refresh","token_type":"Bearer","expires_in":3600,"scope":"openid chatgpt.tokens.use.direct offline_access"}"#,
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.flush().await;
                }
            }
        });

        // Saved 55 minutes ago with an hour of life: inside the refresh skew.
        let (_dir, store) = store_with(
            vec![super::super::flow::PLAN_SCOPE],
            55,
            Some("single-use-refresh"),
        );
        let source = std::sync::Arc::new(ChatGptCredentialSource::with_client_and_endpoint(
            store,
            reqwest::Client::new(),
            format!("http://{addr}/token"),
        ));

        let (first, second) = tokio::join!(source.access_token(), source.access_token());
        let first = first.expect("the first caller must be served");
        let second = second.expect("the second caller must be served by the shared rotation");
        assert_eq!(first, "fresh-access");
        assert_eq!(second, "fresh-access");
        assert_eq!(
            requests.load(Ordering::SeqCst),
            1,
            "concurrent callers must share one rotation, not double-present the refresh token"
        );

        // The rotated pair is what the store now holds — the next refresh
        // presents the NEW refresh token, not the consumed one.
        let rotated = source.store.load().unwrap().expect("record persists");
        assert_eq!(rotated.access_token, "fresh-access");
        assert_eq!(rotated.refresh_token.as_deref(), Some("rotated-refresh"));
    }
}
