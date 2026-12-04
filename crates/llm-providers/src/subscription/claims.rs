//! ID-token claims: every check that does not need a public key.
//!
//! The ID token returned by the token endpoint identifies the ChatGPT account
//! that authorized the sign-in. It is a JWT, and the flow's documentation
//! requires checking four things before the credential is stored: the issuer,
//! the audience (the *issued* client id), the expiry, and the `nonce` from the
//! attempt.
//!
//! All four checks live here. The signature proof is a separate guarantee and
//! lives in [`super::jwks`]; so does the decoding — the claims reach this
//! module already parsed and signature-checked, so there is no path here that
//! can be handed an UNVERIFIED token. Both guarantees must pass before a
//! credential is stored, and [`SignatureVerification`] records which ran so a
//! status surface can state the stored credential's assurance level rather
//! than implying a verification that did not happen.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use shared::error::{Error, Result};

/// The only issuer this module accepts. A token from anywhere else is not a
/// credential for the ChatGPT-plan route and is refused rather than stored.
pub const ISSUER: &str = "https://auth.openai.com";

/// Clock skew allowed on the expiry check. The token's lifetime is an hour, so
/// a minute of leeway costs nothing and absorbs a consumer whose clock drifts.
const EXPIRY_LEEWAY_SECONDS: i64 = 60;

/// Whether the ID token's signature was checked against the provider's JWKS.
///
/// Stored with the credential because the answer changes what the credential
/// means: the issuer/audience/expiry/nonce checks below bound which token can
/// be accepted, but only a signature check proves the token was minted by the
/// issuer rather than assembled by anything that can answer a loopback
/// callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SignatureVerification {
    /// No signature check was performed.
    #[default]
    NotPerformed,
    /// The signature was verified against the issuer's published JWKS.
    Verified,
}

impl SignatureVerification {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotPerformed => "not_performed",
            Self::Verified => "verified",
        }
    }
}

/// `aud` is a single string on some issuers and an array on others, so both
/// shapes must parse.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Audience {
    Single(String),
    Many(Vec<String>),
}

impl Audience {
    fn contains(&self, candidate: &str) -> bool {
        match self {
            Self::Single(value) => value == candidate,
            Self::Many(values) => values.iter().any(|value| value == candidate),
        }
    }
}

/// The claims this module consumes. Unknown claims are ignored — the token
/// carries more than this, and a strict struct would reject a token for
/// gaining a claim.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdTokenClaims {
    pub sub: Option<String>,
    pub iss: Option<String>,
    pub aud: Option<Audience>,
    pub exp: Option<i64>,
    pub nonce: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub iat: Option<i64>,
}

impl IdTokenClaims {
    /// Run every check that does not require the issuer's public key.
    ///
    /// `expected_client_id` is the *issued* client id used for the exchange —
    /// the token's audience must name it, which is what stops a token minted
    /// for a different registration from being adopted here. `expected_nonce`
    /// is the nonce generated for this attempt.
    pub fn validate(
        &self,
        expected_client_id: &str,
        expected_nonce: &str,
        now: DateTime<Utc>,
    ) -> Result<()> {
        match self.iss.as_deref() {
            Some(issuer) if issuer == ISSUER => {}
            Some(other) => {
                return Err(Error::Config(format!(
                    "ChatGPT sign-in returned an ID token from issuer '{other}'; \
                     expected '{ISSUER}'"
                )))
            }
            None => return Err(Error::Config("ID token carries no issuer".to_string())),
        }

        match self.aud.as_ref() {
            Some(audience) if audience.contains(expected_client_id) => {}
            Some(_) => {
                return Err(Error::Config(
                    "ID token audience does not name this client registration; \
                     refusing to adopt it"
                        .to_string(),
                ))
            }
            None => return Err(Error::Config("ID token carries no audience".to_string())),
        }

        match self.exp {
            Some(exp) => {
                let expires_at = DateTime::from_timestamp(exp, 0).ok_or_else(|| {
                    Error::Config(format!("ID token expiry '{exp}' is not a valid timestamp"))
                })?;
                if now.timestamp() - EXPIRY_LEEWAY_SECONDS >= expires_at.timestamp() {
                    return Err(Error::Config(
                        "ID token has expired; sign in again".to_string(),
                    ));
                }
            }
            None => return Err(Error::Config("ID token carries no expiry".to_string())),
        }

        match self.nonce.as_deref() {
            Some(nonce) if nonce == expected_nonce => {}
            Some(_) => {
                return Err(Error::Config(
                    "ID token nonce does not match the pending authorization attempt".to_string(),
                ))
            }
            None => {
                return Err(Error::Config(
                    "ID token carries no nonce; the attempt cannot be confirmed".to_string(),
                ))
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The claim set a well-formed token carries — the shape every check
    /// below starts from. The claims reach this module already parsed and
    /// signature-checked (`super::jwks` does both), so the checks are
    /// exercised on the claims themselves.
    fn claims(aud: Audience, exp_offset: i64, nonce: &str) -> IdTokenClaims {
        IdTokenClaims {
            sub: Some("user-123".to_string()),
            iss: Some(ISSUER.to_string()),
            aud: Some(aud),
            exp: Some(Utc::now().timestamp() + exp_offset),
            nonce: Some(nonce.to_string()),
            email: Some("operator@example.com".to_string()),
            iat: None,
        }
    }

    fn one_client(id: &str) -> Audience {
        Audience::Single(id.to_string())
    }

    #[test]
    fn a_well_formed_claim_set_passes_every_check() {
        let parsed = claims(one_client("oaiapp_abc"), 3600, "nonce-1");
        assert_eq!(parsed.email.as_deref(), Some("operator@example.com"));
        assert!(parsed.validate("oaiapp_abc", "nonce-1", Utc::now()).is_ok());
    }

    #[test]
    fn array_audience_is_accepted_too() {
        let parsed = claims(
            Audience::Many(vec!["other-client".to_string(), "oaiapp_abc".to_string()]),
            3600,
            "nonce-1",
        );
        assert!(parsed.validate("oaiapp_abc", "nonce-1", Utc::now()).is_ok());
    }

    #[test]
    fn a_token_minted_for_another_registration_is_refused() {
        // The audience check is what keeps a token issued for a different
        // client registration from being adopted by this one.
        let parsed = claims(one_client("oaiapp_someone_else"), 3600, "n");
        assert!(parsed.validate("oaiapp_abc", "n", Utc::now()).is_err());
    }

    #[test]
    fn a_replayed_nonce_is_refused() {
        let parsed = claims(one_client("oaiapp_abc"), 3600, "old-nonce");
        assert!(parsed
            .validate("oaiapp_abc", "fresh-nonce", Utc::now())
            .is_err());
    }

    #[test]
    fn a_foreign_issuer_is_refused() {
        let mut parsed = claims(one_client("oaiapp_abc"), 3600, "n");
        parsed.iss = Some("https://evil.example".to_string());
        assert!(parsed.validate("oaiapp_abc", "n", Utc::now()).is_err());
    }

    #[test]
    fn an_expired_token_is_refused_and_a_just_expired_one_still_passes_leeway() {
        let expired = claims(one_client("oaiapp_abc"), -600, "n");
        assert!(expired.validate("oaiapp_abc", "n", Utc::now()).is_err());

        // Inside the leeway window: a clock that is a few seconds behind must
        // not turn a usable token into a failed sign-in.
        let fresh = claims(one_client("oaiapp_abc"), 30, "n");
        assert!(fresh.validate("oaiapp_abc", "n", Utc::now()).is_ok());
    }

    /// The claim set with one required claim cleared.
    fn without(claim: &str) -> IdTokenClaims {
        let mut parsed = claims(one_client("oaiapp_abc"), 3600, "n");
        match claim {
            "iss" => parsed.iss = None,
            "aud" => parsed.aud = None,
            "exp" => parsed.exp = None,
            "nonce" => parsed.nonce = None,
            other => panic!("unknown claim '{other}'"),
        }
        parsed
    }

    #[test]
    fn a_token_missing_a_required_claim_is_refused_rather_than_defaulted() {
        for missing in ["iss", "aud", "exp", "nonce"] {
            let parsed = without(missing);
            assert!(
                parsed.validate("oaiapp_abc", "n", Utc::now()).is_err(),
                "a claim set with no '{missing}' was accepted"
            );
        }
    }

    #[test]
    fn signature_verification_defaults_to_not_performed() {
        // The default must be the honest one: a credential is never described
        // as signature-verified unless a verification actually ran.
        assert_eq!(
            SignatureVerification::default(),
            SignatureVerification::NotPerformed
        );
        assert_eq!(
            SignatureVerification::NotPerformed.as_str(),
            "not_performed"
        );
    }
}
