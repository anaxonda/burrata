//! Public-address policy shared by every provider that connects to a remote
//! host. Production behaviour only: test fixtures that fake DNS wrap
//! [`resolve_public_addresses`] app-side (see `acquisition::public_addresses`).

use std::time::Duration;

pub fn is_public_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v) => {
            !v.is_private()
                && !v.is_loopback()
                && !v.is_link_local()
                && !v.is_unspecified()
                && !v.is_multicast()
                && !v.is_broadcast()
                && v.octets()[0] != 0
                && v.octets()[0] < 224
                && !(v.octets()[0] == 100 && (64..=127).contains(&v.octets()[1]))
        }
        std::net::IpAddr::V6(v) => {
            !v.is_loopback()
                && !v.is_unspecified()
                && !v.is_multicast()
                && (v.segments()[0] & 0xfe00) != 0xfc00
                && (v.segments()[0] & 0xffc0) != 0xfe80
                && v.to_ipv4_mapped()
                    .map(|x| is_public_ip(x.into()))
                    .unwrap_or(true)
        }
    }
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
