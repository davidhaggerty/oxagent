//! RS256 verification of the ID token against the issuer's published JWKS.
//!
//! Claim semantics — issuer, audience, expiry, nonce — stay in
//! [`super::claims`]; this module adds the one thing they cannot prove: that
//! the token was actually minted by the issuer rather than assembled by
//! anything able to answer a loopback callback. It reads the issuer's
//! published key set, pins the header to RS256, selects the key by `kid`, and
//! verifies the signature through `jsonwebtoken` (ring underneath — the same
//! crypto stack rustls compiles).

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use jsonwebtoken::jwk::{AlgorithmParameters, JwkSet};
use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use shared::error::{Error, Result};

use super::claims::{IdTokenClaims, ISSUER};

/// JWKS discovery follows the issuer rather than a second constant: the token
/// is only trusted for this issuer, so its keys are read from that issuer's
/// published set and nowhere else.
pub fn jwks_url() -> String {
    format!("{ISSUER}/.well-known/jwks.json")
}

/// One fetch, one parse — the key set is read fresh per sign-in and not
/// cached, so a rotated key is picked up on the next sign-in without a
/// process restart.
const JWKS_REQUEST_TIMEOUT_SECONDS: u64 = 10;

/// Fetch the issuer's current JWKS over the sign-in client.
pub(crate) async fn fetch_jwks(client: &reqwest::Client) -> Result<Vec<u8>> {
    let response = client
        .get(jwks_url())
        .timeout(std::time::Duration::from_secs(JWKS_REQUEST_TIMEOUT_SECONDS))
        .send()
        .await
        .map_err(|error| Error::Llm(format!("ChatGPT JWKS fetch could not be sent: {error}")))?;
    let status = response.status();
    let body = response
        .bytes()
        .await
        .map_err(|error| Error::Llm(format!("ChatGPT JWKS response failed: {error}")))?;
    if !status.is_success() {
        return Err(Error::Llm(format!(
            "ChatGPT JWKS fetch was refused with HTTP {status}"
        )));
    }
    Ok(body.to_vec())
}

/// Verify `id_token`'s RS256 signature against `jwks_body` and return its
/// claims. The returned claims are still untrusted until
/// [`IdTokenClaims::validate`] has also run — this proves the issuer minted
/// the token, not that it names this client registration, this attempt's
/// nonce, or a live expiry.
pub(crate) fn verify_and_decode(id_token: &str, jwks_body: &[u8]) -> Result<IdTokenClaims> {
    let header = decode_header(id_token)
        .map_err(|error| Error::Config(format!("ID token header is unreadable: {error}")))?;
    // An `alg` other than RS256 is refused before any key is consulted: a
    // token that names a weaker algorithm is a downgrade attempt, not a
    // variant to accommodate.
    if header.alg != Algorithm::RS256 {
        return Err(Error::Config(format!(
            "ID token names signing algorithm '{:?}'; only RS256 is accepted",
            header.alg
        )));
    }
    let kid = header
        .kid
        .as_deref()
        .filter(|kid| !kid.is_empty())
        .ok_or_else(|| {
            Error::Config(
                "ID token names no key id; it cannot be matched against the \
                 issuer's published keys"
                    .to_string(),
            )
        })?;
    let jwks: JwkSet = serde_json::from_slice(jwks_body)
        .map_err(|error| Error::Config(format!("issuer JWKS is not a usable key set: {error}")))?;
    let jwk = jwks
        .keys
        .iter()
        .find(|key| key.common.key_id.as_deref() == Some(kid))
        .ok_or_else(|| {
            Error::Config(format!(
                "issuer JWKS publishes no key with id '{kid}'; refusing to verify \
                 against a different key"
            ))
        })?;
    let (modulus, exponent) = match &jwk.algorithm {
        AlgorithmParameters::RSA(rsa) => (&rsa.n, &rsa.e),
        other => {
            return Err(Error::Config(format!(
                "issuer published key '{kid}' as {other:?}, which cannot verify an \
                 RS256 token"
            )))
        }
    };
    let decode_component = |value: &str| {
        URL_SAFE_NO_PAD
            .decode(value.trim_end_matches('='))
            .map_err(|error| {
                Error::Config(format!(
                    "issuer JWKS carries an unreadable component: {error}"
                ))
            })
    };
    let modulus = decode_component(modulus)?;
    let exponent = decode_component(exponent)?;
    let decoding_key = DecodingKey::from_rsa_raw_components(&modulus, &exponent);
    // The claim checks stay off here: issuer/audience/expiry semantics are
    // `IdTokenClaims::validate`'s job and run next, so this call is the
    // signature proof alone.
    let mut validation = Validation::new(Algorithm::RS256);
    validation.validate_exp = false;
    validation.validate_aud = false;
    validation.required_spec_claims.clear();
    decode::<IdTokenClaims>(id_token, &decoding_key, &validation)
        .map(|data| data.claims)
        .map_err(|error| {
            Error::Config(format!(
                "ID token signature did not verify against the issuer's JWKS: {error}"
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use jsonwebtoken::{encode, EncodingKey, Header};
    use rsa::pkcs1::{EncodeRsaPrivateKey, LineEnding};
    use rsa::traits::PublicKeyParts;
    use rsa::RsaPrivateKey;

    const TEST_KID: &str = "jwk-test-key";

    fn rsa_key() -> RsaPrivateKey {
        RsaPrivateKey::new(&mut rand::rngs::OsRng, 2048).expect("test keygen")
    }

    fn signing_key(key: &RsaPrivateKey) -> EncodingKey {
        let pem = key.to_pkcs1_pem(LineEnding::LF).expect("pem");
        EncodingKey::from_rsa_pem(pem.as_bytes()).expect("encoding key")
    }

    fn issuer_jwks(key: &RsaPrivateKey) -> String {
        let modulus = URL_SAFE_NO_PAD.encode(key.n().to_bytes_be());
        let exponent = URL_SAFE_NO_PAD.encode(key.e().to_bytes_be());
        format!(
            r#"{{"keys":[{{"kty":"RSA","kid":"{TEST_KID}","n":"{modulus}","e":"{exponent}"}}]}}"#
        )
    }

    fn sample_claims() -> serde_json::Value {
        serde_json::json!({
            "sub": "user-123",
            "iss": ISSUER,
            "aud": "oaiapp_abc",
            "exp": chrono::Utc::now().timestamp() + 3600,
            "nonce": "nonce-1",
        })
    }

    fn sign(claims: serde_json::Value, key: &EncodingKey, kid: Option<&str>) -> String {
        let header = Header {
            kid: kid.map(str::to_string),
            ..Header::new(Algorithm::RS256)
        };
        encode(&header, &claims, key).expect("test token signs")
    }

    #[test]
    fn a_token_signed_by_a_published_key_verifies_and_decodes() {
        let key = rsa_key();
        let jwks = issuer_jwks(&key);
        let token = sign(sample_claims(), &signing_key(&key), Some(TEST_KID));
        let claims = verify_and_decode(&token, jwks.as_bytes()).expect("verifies");
        assert_eq!(claims.sub.as_deref(), Some("user-123"));
    }

    #[test]
    fn a_structurally_broken_token_is_refused_before_any_key_is_consulted() {
        // A token that is not a JWT at all never reaches the signature check:
        // the header is read first, so a malformed token is refused before a
        // key is looked up. The shapes cover too few segments, too many, and
        // a payload that is not base64url.
        for broken in ["not-a-jwt", "only.two", "a.!!!.c"] {
            let error = verify_and_decode(broken, b"{}").unwrap_err();
            assert!(error.to_string().contains("header"), "{broken}: {error}");
        }
    }

    #[test]
    fn a_token_signed_by_an_unpublished_key_is_refused() {
        let published = rsa_key();
        let jwks = issuer_jwks(&published);
        let rogue = signing_key(&rsa_key());
        let token = sign(sample_claims(), &rogue, Some(TEST_KID));
        let error = verify_and_decode(&token, jwks.as_bytes()).unwrap_err();
        assert!(error.to_string().contains("JWKS"), "{error}");
    }

    #[test]
    fn a_tampered_payload_is_refused() {
        let key = rsa_key();
        let jwks = issuer_jwks(&key);
        let token = sign(sample_claims(), &signing_key(&key), Some(TEST_KID));
        let mut parts: Vec<String> = token.split('.').map(str::to_string).collect();
        let mut payload = URL_SAFE_NO_PAD
            .decode(parts[1].as_bytes())
            .expect("payload decodes");
        payload[0] ^= 0xff;
        parts[1] = URL_SAFE_NO_PAD.encode(&payload);
        assert!(verify_and_decode(&parts.join("."), jwks.as_bytes()).is_err());
    }

    #[test]
    fn a_token_without_a_kid_cannot_pick_a_key() {
        let key = rsa_key();
        let jwks = issuer_jwks(&key);
        let token = sign(sample_claims(), &signing_key(&key), None);
        let error = verify_and_decode(&token, jwks.as_bytes()).unwrap_err();
        assert!(error.to_string().contains("key id"), "{error}");
    }

    #[test]
    fn a_kid_the_set_does_not_publish_is_refused() {
        let key = rsa_key();
        let jwks = issuer_jwks(&key);
        let token = sign(
            sample_claims(),
            &signing_key(&key),
            Some("someone-elses-key"),
        );
        let error = verify_and_decode(&token, jwks.as_bytes()).unwrap_err();
        assert!(error.to_string().contains("someone-elses-key"), "{error}");
    }

    #[test]
    fn an_alg_other_than_rs256_is_refused_before_any_key_is_consulted() {
        let header = Header {
            kid: Some(TEST_KID.to_string()),
            ..Header::new(Algorithm::HS256)
        };
        let token = encode(
            &header,
            &sample_claims(),
            &EncodingKey::from_secret(b"symmetric"),
        )
        .expect("hmac token signs");
        // The set is deliberately empty of HMAC keys: the refusal must come
        // from the algorithm pin, not the key lookup.
        let error = verify_and_decode(&token, br#"{"keys":[]}"#).unwrap_err();
        assert!(error.to_string().contains("RS256"), "{error}");
    }

    #[test]
    fn a_jwks_body_that_is_not_a_key_set_is_refused() {
        let key = rsa_key();
        let token = sign(sample_claims(), &signing_key(&key), Some(TEST_KID));
        let error = verify_and_decode(&token, b"not json").unwrap_err();
        assert!(error.to_string().contains("key set"), "{error}");
    }

    #[test]
    fn jwks_discovery_follows_the_issuer() {
        assert_eq!(jwks_url(), "https://auth.openai.com/.well-known/jwks.json");
    }
}
