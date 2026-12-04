//! PKCE S256 plus the per-attempt OIDC `state` and `nonce`.
//!
//! RFC 7636 requires the verifier to be 43–128 characters from the unreserved
//! set `[A-Za-z0-9-._~]`; 32 random bytes base64url-encoded without padding is
//! exactly 43 characters and is the shortest compliant length, so that is what
//! this produces. The challenge is the base64url SHA-256 of the verifier, also
//! unpadded — `code_challenge_method=S256` is the only method the authorization
//! endpoint accepts for this flow.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use rand::RngCore;
use sha2::{Digest, Sha256};
use shared::error::{Error, Result};

/// Entropy behind the verifier: 32 bytes encodes to the 43-character minimum.
const VERIFIER_BYTES: usize = 32;
/// Entropy behind `state` and `nonce`. Both are per-attempt and compared
/// byte-for-byte on return, so 16 bytes is ample to make a collision
/// infeasible without bloating the authorization URL.
const ATTEMPT_BYTES: usize = 16;

/// One authorization attempt's PKCE material and its anti-forgery values.
///
/// `state` binds the callback to this attempt; `nonce` binds the ID token to
/// this attempt. Neither survives the attempt — a fresh set is generated for
/// every sign-in, per the flow's documentation.
#[derive(Clone)]
pub struct PkceAttempt {
    verifier: String,
    challenge: String,
    state: String,
    nonce: String,
}

impl std::fmt::Debug for PkceAttempt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The verifier is the PKCE secret: anyone holding it and the
        // authorization code can complete the exchange, so it must not reach a
        // log line. `state` and `nonce` travel through the browser and are not
        // secrets, so they stay visible — they are what makes a failing sign-in
        // diagnosable.
        f.debug_struct("PkceAttempt")
            .field("verifier", &"<redacted>")
            .field("challenge", &self.challenge)
            .field("state", &self.state)
            .field("nonce", &self.nonce)
            .finish()
    }
}

impl PkceAttempt {
    /// Generate a fresh attempt with OS entropy.
    pub fn generate() -> Self {
        let verifier = random_b64url(VERIFIER_BYTES);
        Self {
            challenge: challenge_for(&verifier),
            verifier,
            state: random_b64url(ATTEMPT_BYTES),
            nonce: random_b64url(ATTEMPT_BYTES),
        }
    }

    /// The `code_verifier` presented to the token endpoint.
    pub fn verifier(&self) -> &str {
        &self.verifier
    }

    /// The `code_challenge` presented to the authorization endpoint.
    pub fn challenge(&self) -> &str {
        &self.challenge
    }

    /// The value the authorization server must echo back on the callback.
    pub fn state(&self) -> &str {
        &self.state
    }

    /// The value the ID token's `nonce` claim must match.
    pub fn nonce(&self) -> &str {
        &self.nonce
    }

    /// Confirm the callback belongs to this attempt.
    ///
    /// A mismatch means the callback is not the answer to this request, so the
    /// caller must not exchange the code.
    pub(crate) fn validate_state(&self, returned: &str) -> Result<()> {
        // Constant-time is unnecessary here: both values are public within the
        // attempt and echoed through the browser.
        if returned != self.state {
            return Err(Error::Config(
                "ChatGPT sign-in callback carried a state that does not match the \
                 pending authorization attempt; refusing to exchange the code"
                    .to_string(),
            ));
        }
        Ok(())
    }
}

/// base64url(SHA-256(verifier)) without padding — the S256 challenge.
fn challenge_for(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

/// `count` random bytes, base64url-encoded without padding.
fn random_b64url(count: usize) -> String {
    let mut buffer = vec![0u8; count];
    rand::thread_rng().fill_bytes(&mut buffer);
    URL_SAFE_NO_PAD.encode(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_verifier_is_the_minimum_compliant_length() {
        // 32 bytes -> 43 base64url characters, the RFC 7636 floor.
        let attempt = PkceAttempt::generate();
        assert_eq!(attempt.verifier().len(), 43);
        assert_eq!(attempt.challenge().len(), 43);
        assert_eq!(attempt.state().len(), 22);
        assert_eq!(attempt.nonce().len(), 22);
    }

    #[test]
    fn generated_values_use_only_the_unreserved_alphabet() {
        let attempt = PkceAttempt::generate();
        for value in [attempt.verifier(), attempt.challenge()] {
            assert!(
                value
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-._~".contains(c)),
                "non-unreserved character in {value}"
            );
        }
        // base64url must never emit the standard alphabet's '+' or '/'.
        assert!(!attempt.verifier().contains(['+', '/']));
        assert!(!attempt.verifier().contains('='));
    }

    #[test]
    fn challenge_matches_an_independent_sha256_implementation() {
        // Expected values produced by Python's hashlib, so this asserts the
        // digest rather than restating this module's own arithmetic.
        assert_eq!(
            challenge_for("oxagent-verifier-0123456789abcdefghijklmnopqrs"),
            "o0-ApZR_oD0ayaN8IfEvRzoFSOXkzRTvzQxCo_mqQ-E"
        );
        assert_eq!(
            challenge_for("A1b2C3d4E5f6G7h8I9j0K_l-m.n~oPqRsTuVwXyZ0123456789-._~abc"),
            "34zahBn_lzQVXZZTY6mEYdcOEUTVHL4lJQkOv5CmTx8"
        );
    }

    #[test]
    fn each_attempt_is_fresh() {
        let first = PkceAttempt::generate();
        let second = PkceAttempt::generate();
        assert_ne!(first.verifier(), second.verifier());
        assert_ne!(first.state(), second.state());
        assert_ne!(first.nonce(), second.nonce());
    }

    #[test]
    fn state_must_match_exactly() {
        let attempt = PkceAttempt::generate();
        assert!(attempt.validate_state(attempt.state()).is_ok());
        assert!(attempt.validate_state("not-the-state").is_err());
        assert!(attempt.validate_state("").is_err());
    }

    #[test]
    fn debug_never_leaks_the_verifier() {
        // The verifier is a short-lived secret; it must not reach a log line
        // through a derived Debug on a struct that happens to hold it.
        let attempt = PkceAttempt::generate();
        let rendered = format!("{attempt:?}");
        assert!(rendered.contains("verifier"));
        assert!(!rendered.contains(attempt.verifier()));
    }
}
