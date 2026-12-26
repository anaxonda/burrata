//! Public-address policy shared by every provider that connects to a remote
//! host. Production behaviour only: test fixtures that fake DNS wrap
//! [`resolve_public_addresses`] app-side (see `acquisition::public_addresses`).

use std::time::Duration;

pub use burrata_core::public_url::is_public_ip;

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
