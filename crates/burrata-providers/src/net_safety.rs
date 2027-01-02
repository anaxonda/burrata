//! Public-address policy shared by every provider that connects to a remote
//! host. Production behaviour only: test fixtures that fake DNS wrap
//! [`resolve_public_addresses`] app-side (see `acquisition::public_addresses`).

use std::time::Duration;

pub use burrata_core::audio_source::TransportPolicy;
pub use burrata_core::public_url::is_public_ip;

/// Make a client that keeps a source's address rule for every request it
/// sends: the first one, byte ranges, reconnects and each redirect. An open
/// source leaves the client as it was. A macro, because the player's stream
/// reader is built on another reqwest version than the rest of the app.
#[macro_export]
macro_rules! restrict_client {
    ($($reqwest:ident)::+, $policy:expr, $builder:expr) => {{
        use $($reqwest)::+ as rq;
        use $crate::net_safety::TransportPolicy;

        /// DNS that only ever answers with public addresses, so the
        /// connection goes to exactly what was checked.
        struct PublicDns;
        impl rq::dns::Resolve for PublicDns {
            fn resolve(&self, name: rq::dns::Name) -> rq::dns::Resolving {
                Box::pin(async move {
                    let addresses = $crate::net_safety::public_dns(name.as_str()).await?;
                    Ok(Box::new(addresses.into_iter()) as rq::dns::Addrs)
                })
            }
        }

        let policy: TransportPolicy = $policy;
        let builder: rq::ClientBuilder = $builder;
        if policy == TransportPolicy::Open {
            builder
        } else {
            builder
                .no_proxy()
                .https_only(true)
                .dns_resolver(std::sync::Arc::new(PublicDns))
                .redirect(rq::redirect::Policy::custom(move |attempt| {
                    if attempt.previous().len() > 5 {
                        attempt.error("Too many redirects")
                    } else if policy.allows(attempt.url()) {
                        attempt.follow()
                    } else {
                        attempt.error("The source redirected to another site")
                    }
                }))
        }
    }};
}

/// The addresses of a restricted source's host: all public, or none.
pub async fn public_dns(
    host: &str,
) -> Result<Vec<std::net::SocketAddr>, Box<dyn std::error::Error + Send + Sync>> {
    let addresses = tokio::net::lookup_host((host, 443))
        .await?
        .collect::<Vec<_>>();
    if addresses.is_empty() || addresses.iter().any(|a| !is_public_ip(a.ip())) {
        return Err("Source resolves to a nonpublic address".into());
    }
    Ok(addresses)
}

pub async fn resolve_public_addresses(url: &url::Url) -> Result<Vec<std::net::SocketAddr>, String> {
    let host = url.host_str().ok_or("Missing hostname")?;
    let addresses = tokio::time::timeout(
        Duration::from_secs(10),
        tokio::net::lookup_host((host, 443)),
    )
    .await
    .map_err(|_| "DNS lookup timed out")?
    .map_err(|e| format!("DNS lookup failed: {e}"))?
    .collect::<Vec<_>>();
    if addresses.is_empty() || addresses.iter().any(|a| !is_public_ip(a.ip())) {
        return Err("Source resolves to a nonpublic address".into());
    }
    Ok(addresses)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_restricted_source_never_connects_to_a_private_answer() {
        assert!(public_dns("localhost").await.is_err());
    }
}
