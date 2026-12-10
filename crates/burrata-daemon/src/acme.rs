//! ACME DNS-01 issuance (chain step a) with `instant-acme`.
//!
//! [`AcmeIssuer`] is a trait so the chain logic is testable without a CA; the
//! real implementation talks to Let's Encrypt (staging when configured) and
//! writes the challenge TXT record through a [`DnsProvider`], removing it
//! again whatever the outcome. Live issuance is not exercised by the tests
//! (no real ACME endpoint may be contacted from them).
use crate::dns::DnsProvider;
use async_trait::async_trait;
use instant_acme::{
    Account, AccountCredentials, AuthorizationStatus, ChallengeType, Identifier, LetsEncrypt,
    NewAccount, NewOrder, OrderStatus, RetryPolicy,
};
use rcgen::{CertificateParams, DistinguishedName, KeyPair};
use sha2::{Digest, Sha256};
use std::{path::PathBuf, time::Duration};

pub struct AcmeRequest {
    pub directory_url: String,
    pub email: Option<String>,
    pub domain: String,
    /// Where the account credentials are kept (owner-only).
    pub account_dir: PathBuf,
    /// Pause after publishing the TXT record before asking the CA to check.
    pub propagation: Duration,
}

pub struct IssuedCert {
    pub chain_pem: String,
    pub key_pem: String,
}

#[async_trait]
pub trait AcmeIssuer: Send + Sync {
    async fn obtain(
        &self,
        request: &AcmeRequest,
        dns: &dyn DnsProvider,
    ) -> Result<IssuedCert, String>;
}

/// Directory URL for the configuration: an explicit `acmeDirectory`, else the
/// Let's Encrypt staging or production endpoint.
pub fn directory_url(staging: bool, explicit: Option<&str>) -> String {
    match explicit {
        Some(url) => url.to_owned(),
        None if staging => LetsEncrypt::Staging.url().to_owned(),
        None => LetsEncrypt::Production.url().to_owned(),
    }
}

pub struct InstantAcme;

fn acme_error(error: impl std::fmt::Display) -> String {
    format!("ACME: {error}")
}

fn account_file(request: &AcmeRequest) -> PathBuf {
    let digest = Sha256::digest(request.directory_url.as_bytes());
    let short: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    request.account_dir.join(format!("account-{short}.json"))
}

async fn account(request: &AcmeRequest) -> Result<Account, String> {
    let path = account_file(request);
    if let Ok(bytes) = std::fs::read(&path) {
        if let Ok(credentials) = serde_json::from_slice::<AccountCredentials>(&bytes) {
            return Account::builder()
                .map_err(acme_error)?
                .from_credentials(credentials)
                .await
                .map_err(acme_error);
        }
    }
    let contact = request
        .email
        .as_ref()
        .map(|email| format!("mailto:{email}"));
    let contacts: Vec<&str> = contact.iter().map(String::as_str).collect();
    let (account, credentials) = Account::builder()
        .map_err(acme_error)?
        .create(
            &NewAccount {
                contact: &contacts,
                terms_of_service_agreed: true,
                only_return_existing: false,
            },
            request.directory_url.clone(),
            None,
        )
        .await
        .map_err(acme_error)?;
    let json = serde_json::to_vec(&credentials).map_err(acme_error)?;
    crate::secrets::write_owner_only(
        &request.account_dir,
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("account.json"),
        &json,
    )?;
    Ok(account)
}

#[async_trait]
impl AcmeIssuer for InstantAcme {
    async fn obtain(
        &self,
        request: &AcmeRequest,
        dns: &dyn DnsProvider,
    ) -> Result<IssuedCert, String> {
        let account = account(request).await?;
        let identifiers = [Identifier::Dns(request.domain.clone())];
        let mut order = account
            .new_order(&NewOrder::new(&identifiers))
            .await
            .map_err(acme_error)?;
        let mut published: Vec<(String, String)> = Vec::new();
        let outcome = async {
            let mut authorizations = order.authorizations();
            while let Some(result) = authorizations.next().await {
                let mut authorization = result.map_err(acme_error)?;
                match authorization.status {
                    AuthorizationStatus::Pending => {}
                    AuthorizationStatus::Valid => continue,
                    other => return Err(format!("ACME: authorization is {other:?}")),
                }
                let mut challenge = authorization
                    .challenge(ChallengeType::Dns01)
                    .ok_or("ACME: the CA offered no DNS-01 challenge")?;
                let fqdn = format!("_acme-challenge.{}", challenge.identifier());
                let value = challenge.key_authorization().dns_value();
                let id = dns.add_txt(&fqdn, &value).await?;
                published.push((fqdn, id));
                tokio::time::sleep(request.propagation).await;
                challenge.set_ready().await.map_err(acme_error)?;
            }
            drop(authorizations);
            let status = order
                .poll_ready(&RetryPolicy::new().timeout(Duration::from_secs(120)))
                .await
                .map_err(acme_error)?;
            if status != OrderStatus::Ready {
                return Err(format!("ACME: order ended {status:?}"));
            }
            let key = KeyPair::generate().map_err(acme_error)?;
            let mut params =
                CertificateParams::new(vec![request.domain.clone()]).map_err(acme_error)?;
            params.distinguished_name = DistinguishedName::new();
            let csr = params.serialize_request(&key).map_err(acme_error)?;
            order.finalize_csr(csr.der()).await.map_err(acme_error)?;
            let chain_pem = order
                .poll_certificate(&RetryPolicy::new().timeout(Duration::from_secs(120)))
                .await
                .map_err(acme_error)?;
            Ok(IssuedCert {
                chain_pem,
                key_pem: key.serialize_pem(),
            })
        }
        .await;
        for (fqdn, id) in published {
            if let Err(error) = dns.remove_txt(&fqdn, &id).await {
                eprintln!("burrata-daemon: could not remove the DNS challenge record: {error}");
            }
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_selection_never_defaults_to_production_when_staging_or_explicit() {
        assert!(directory_url(true, None).contains("staging"));
        assert_eq!(
            directory_url(true, Some("https://acme.test/dir")),
            "https://acme.test/dir"
        );
        assert!(!directory_url(false, None).contains("staging"));
    }

    #[test]
    fn account_files_are_per_directory() {
        let make = |url: &str| AcmeRequest {
            directory_url: url.into(),
            email: None,
            domain: "a.example".into(),
            account_dir: "/x".into(),
            propagation: Duration::ZERO,
        };
        assert_ne!(
            account_file(&make("https://a/dir")),
            account_file(&make("https://b/dir"))
        );
    }
}
