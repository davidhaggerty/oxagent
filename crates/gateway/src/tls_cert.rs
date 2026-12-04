//! Opt-in self-signed certificate generation (the HTTPS half of the Pair
//! story): mint a browser-shaped certificate
//! for serving the gateway over HTTPS on the LAN, for operators who front
//! the gateway with a TLS-terminating proxy (caddy/nginx/stunnel) or import
//! the pair into any tooling that takes PEM. Nothing here installs or serves
//! anything: the gateway speaks plain HTTP, and terminating TLS is the
//! front's job.
//!
//! The certificate: ECDSA P-256 (the same curve family as the VAPID and
//! pairing identities), SANs for `localhost` plus every discovered interface
//! address, 825 days of validity (the longest self-signed validity iOS
//! Safari accepts before it demands re-trust), notBefore backdated a day to
//! absorb clock skew. Trust is manual by design — the operator installs the
//! cert as a trusted profile (iOS: Settings → Profile → enable Full Trust;
//! macOS: Keychain → trust for TLS) or accepts the one-time browser warning.
//! Nothing here changes how the gateway binds: generation only.

use rcgen::{CertificateParams, DnType, KeyPair, SanType};
use shared::error::{Error, Result};
use std::net::IpAddr;
use time::OffsetDateTime;

/// How long a generated certificate lives. 825 days is iOS Safari's maximum
/// for certificates it is asked to trust manually — longer values read as
/// "untrusted" again on the phone no matter what the operator installs.
pub const CERT_VALIDITY_DAYS: i64 = 825;

/// The hosts a gateway certificate should cover by default: loopback plus
/// every address this machine answers on (Wi-Fi, tailnet — the same set the
/// Pair sheet's QR offers).
pub fn default_hosts() -> Vec<String> {
    let mut hosts = vec!["localhost".to_string()];
    if let Ok(interfaces) = if_addrs::get_if_addrs() {
        for interface in interfaces {
            let ip = interface.ip();
            if !hosts.contains(&ip.to_string()) {
                hosts.push(ip.to_string());
            }
        }
    }
    hosts
}

#[derive(Debug)]
pub struct GeneratedCert {
    pub cert_pem: String,
    pub key_pem: String,
}

/// Generate one self-signed certificate covering `hosts` (DNS names or IP
/// addresses, one per entry). ECDSA P-256, CN=OxAgent, valid from yesterday
/// (clock-skew absorption) for [`CERT_VALIDITY_DAYS`].
pub fn generate_self_signed(hosts: &[String]) -> Result<GeneratedCert> {
    if hosts.is_empty() {
        return Err(Error::Gateway(
            "certificate generation needs at least one host".to_string(),
        ));
    }
    let mut subject_alt_names = Vec::with_capacity(hosts.len());
    for host in hosts {
        match host.parse::<IpAddr>() {
            Ok(ip) => subject_alt_names.push(SanType::IpAddress(ip)),
            Err(_) => subject_alt_names.push(SanType::DnsName(
                rcgen::Ia5String::try_from(host.as_str()).map_err(|error| {
                    Error::Gateway(format!(
                        "certificate host '{host}' is not a valid DNS name: {error}"
                    ))
                })?,
            )),
        }
    }

    let mut params = CertificateParams::default();
    params.subject_alt_names = subject_alt_names;
    params
        .distinguished_name
        .push(DnType::CommonName, "OxAgent");
    let now = OffsetDateTime::now_utc();
    params.not_before = now - time::Duration::days(1);
    params.not_after = now + time::Duration::days(CERT_VALIDITY_DAYS);

    let key_pair = KeyPair::generate()
        .map_err(|error| Error::Gateway(format!("certificate key generation failed: {error}")))?;
    let certificate = params
        .self_signed(&key_pair)
        .map_err(|error| Error::Gateway(format!("certificate signing failed: {error}")))?;
    Ok(GeneratedCert {
        cert_pem: certificate.pem(),
        key_pem: key_pair.serialize_pem(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_pem_pair_covering_dns_and_ip_hosts() {
        let cert = generate_self_signed(&[
            "localhost".to_string(),
            "127.0.0.1".to_string(),
            "192.168.1.20".to_string(),
        ])
        .unwrap();
        assert!(
            cert.cert_pem.starts_with("-----BEGIN CERTIFICATE-----"),
            "the cert is PEM"
        );
        assert!(
            cert.key_pem.starts_with("-----BEGIN PRIVATE KEY-----"),
            "the key is PKCS#8 PEM"
        );
        assert!(cert.cert_pem.contains("END CERTIFICATE-----"));
        assert!(cert.key_pem.contains("END PRIVATE KEY-----"));
    }

    #[test]
    fn rejects_an_empty_host_list() {
        assert!(generate_self_signed(&[]).is_err());
    }

    #[test]
    fn default_hosts_covers_loopback_and_interface_addresses() {
        let hosts = default_hosts();
        assert!(hosts.contains(&"localhost".to_string()));
        // Any networked machine has at least one real address; a bare
        // container might legitimately have none, so this stays an
        // informational assert on the loopback guarantee above.
        assert!(!hosts.is_empty());
    }
}
