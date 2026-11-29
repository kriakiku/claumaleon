//! The local certificate authority that signs the certificate for `api.anthropic.com`.

use hudsucker::rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, GeneralSubtree, IsCa, KeyPair,
    KeyUsagePurpose, NameConstraints, date_time_ymd,
};
use zeroize::Zeroizing;

use crate::ProxyError;

/// How long a generated CA is valid, in years.
pub const CA_YEARS: i32 = 10;

/// The common name of the generated CA.
pub const CA_NAME: &str = "claumaleon local CA";

/// A CA certificate and its private key, both PEM. The key is wiped on drop and never shown by
/// `Debug`.
#[derive(Clone)]
pub struct CaMaterial {
    /// The certificate; public, given to Claude Code through `NODE_EXTRA_CA_CERTS`.
    pub cert_pem: String,
    /// The PKCS#8 private key; lives only in the secret store and in memory.
    pub key_pem: Zeroizing<String>,
}

impl std::fmt::Debug for CaMaterial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaMaterial").finish_non_exhaustive()
    }
}

impl CaMaterial {
    /// A new CA with a fresh P-256 key, valid from January 1 of the year before `year` for
    /// [`CA_YEARS`] years.
    ///
    /// Its name constraints permit only `api.anthropic.com`: even with its key in hand, nobody
    /// can make a client that trusts it accept a certificate for any other host.
    pub fn generate(year: i32) -> Result<Self, ProxyError> {
        let key = KeyPair::generate().map_err(|_| ProxyError::Ca)?;
        let mut params = CertificateParams::default();
        let mut name = DistinguishedName::new();
        name.push(DnType::CommonName, CA_NAME);
        params.distinguished_name = name;
        params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        params.name_constraints = Some(NameConstraints {
            permitted_subtrees: vec![GeneralSubtree::DnsName(
                claumaleon_route::ANTHROPIC_HOST.to_owned(),
            )],
            excluded_subtrees: Vec::new(),
        });
        params.not_before = date_time_ymd(year - 1, 1, 1);
        params.not_after = date_time_ymd(year - 1 + CA_YEARS, 1, 1);
        let cert = params.self_signed(&key).map_err(|_| ProxyError::Ca)?;
        Ok(Self {
            cert_pem: cert.pem(),
            key_pem: Zeroizing::new(key.serialize_pem()),
        })
    }

    /// Checks that the certificate and key parse and belong together.
    pub fn check(&self) -> Result<(), ProxyError> {
        crate::issuer(self).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_material_is_usable_and_hidden() {
        let ca = CaMaterial::generate(2026).unwrap();
        assert!(ca.cert_pem.starts_with("-----BEGIN CERTIFICATE-----"));
        ca.check().unwrap();
        assert!(!format!("{ca:?}").contains("PRIVATE"));
    }

    #[test]
    fn mismatched_key_is_refused() {
        let a = CaMaterial::generate(2026).unwrap();
        let b = CaMaterial::generate(2026).unwrap();
        let mixed = CaMaterial {
            cert_pem: a.cert_pem,
            key_pem: b.key_pem,
        };
        assert!(mixed.check().is_err());
        let garbage = CaMaterial {
            cert_pem: "x".into(),
            key_pem: Zeroizing::new("y".into()),
        };
        assert!(garbage.check().is_err());
    }
}
