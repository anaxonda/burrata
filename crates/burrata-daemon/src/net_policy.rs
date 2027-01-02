//! One destination policy for every server-side fetch of a remote media URL.
//!
//! A track can resolve to a URL chosen by a provider or a saved radio station,
//! so the daemon must not connect wherever that URL (or a redirect from it)
//! points. The policy:
//!
//! * only `http` and `https`, without embedded credentials;
//! * the host must resolve exclusively to public addresses (loopback,
//!   link-local, private/LAN, CGNAT, metadata, multicast, reserved and
//!   documentation ranges are refused), unless the operator listed that exact
//!   host name as trusted (`BURRATA_STREAM_TRUSTED_HOSTS`);
//! * the vetted addresses are pinned for the connection, so a second DNS
//!   answer (rebinding) is never used;
//! * redirects are followed by hand and every hop is vetted again; upstream
//!   headers are dropped when a redirect leaves the original origin;
//! * ambient proxies are ignored.
//!
//! ffmpeg never receives a URL: the daemon fetches through this policy and
//! supplies an anonymous seekable file or a live pipe (see `stream.rs`).

use crate::own_networks;
use async_trait::async_trait;
use burrata_core::audio_source::TransportPolicy;
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

const MAX_REDIRECTS: usize = 5;
const DNS_TIMEOUT: Duration = Duration::from_secs(5);

/// Why a fetch was refused. Never carries the URL: it may hold credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Url,
    Scheme,
    Credentials,
    Destination,
    Dns,
    TooManyRedirects,
    Upstream,
}

#[async_trait]
pub trait Resolve: Send + Sync {
    async fn resolve(&self, host: &str, port: u16) -> io::Result<Vec<SocketAddr>>;
}

pub struct SystemResolver;

#[async_trait]
impl Resolve for SystemResolver {
    async fn resolve(&self, host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        tokio::time::timeout(DNS_TIMEOUT, tokio::net::lookup_host((host, port)))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "dns timeout"))?
            .map(|found| found.collect())
    }
}

/// True for globally routable unicast addresses only.
pub fn is_public_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => public_v6(ip),
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
        || ip.is_unspecified()
        || ip.is_documentation()
        || o[0] == 0
        || o[0] >= 240
        || (o[0] == 100 && (64..=127).contains(&o[1]))
        || (o[0] == 198 && matches!(o[1], 18 | 19))
        || (o[0] == 192 && o[1] == 0 && o[2] == 0))
}

fn public_v6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return public_v4(mapped);
    }
    let s = ip.segments();
    // Only global unicast 2000::/3.
    if (s[0] & 0xe000) != 0x2000 || (s[0] == 0x2001 && s[1] == 0x0db8) {
        return false;
    }
    let embedded =
        |hi: u16, lo: u16| Ipv4Addr::new((hi >> 8) as u8, hi as u8, (lo >> 8) as u8, lo as u8);
    // 6to4 (2002::/16) and NAT64 (64:ff9b::/96 is outside 2000::/3 already)
    // carry an IPv4 address that must itself be public.
    if s[0] == 0x2002 {
        return public_v4(embedded(s[1], s[2]));
    }
    true
}

#[derive(Clone)]
pub struct NetPolicy {
    resolver: Arc<dyn Resolve>,
    trusted_hosts: Vec<String>,
    /// Host (any port, any scheme) of the owner's saved station.
    station: Option<String>,
    /// Exact origin of a catalog (Radio Browser) station: no wider grant, as
    /// the owner never typed that address.
    catalog: Option<url::Origin>,
    /// Also refuse this machine's own networks, whose devices can have public addresses.
    public_only: bool,
    shared_station: bool,
    /// The rule of the source being fetched, applied to every hop.
    source: TransportPolicy,
    networks: fn() -> Option<Vec<own_networks::Network>>,
}

impl Default for NetPolicy {
    fn default() -> Self {
        let trusted = std::env::var("BURRATA_STREAM_TRUSTED_HOSTS").unwrap_or_default();
        Self::new(
            Arc::new(SystemResolver),
            trusted
                .split(',')
                .map(|host| host.trim().to_ascii_lowercase())
                .filter(|host| !host.is_empty())
                .collect(),
        )
    }
}

/// A synthetic file server for tests: one made-up archive host, where it listens and its
/// certificate. The source's address rule still applies to that host.
#[cfg(test)]
pub(crate) const TEST_HOST: &str = "synthetic.us.archive.org";
#[cfg(test)]
pub(crate) static TEST_SERVER: std::sync::Mutex<Option<(SocketAddr, Vec<u8>)>> =
    std::sync::Mutex::new(None);

fn host_key(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

impl NetPolicy {
    pub fn new(resolver: Arc<dyn Resolve>, trusted_hosts: Vec<String>) -> Self {
        Self {
            resolver,
            trusted_hosts,
            station: None,
            catalog: None,
            public_only: false,
            shared_station: false,
            source: TransportPolicy::Open,
            networks: own_networks::read,
        }
    }

    /// Scoped to the host of one resolver-selected saved station, so an owner's
    /// LAN or tailnet station works with its other ports (an HLS origin next
    /// to the Icecast port) and its redirects within that host. Another host
    /// (including from a redirect or an HLS playlist) gets no grant.
    pub(crate) fn for_station(mut self, url: &str) -> Self {
        self.station = url::Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(host_key));
        self
    }

    /// A station from a community catalog: only its exact origin (scheme,
    /// host and port) is trusted, never other ports of the same host.
    pub(crate) fn for_catalog_station(mut self, url: &str) -> Self {
        self.catalog = url::Url::parse(url).ok().map(|u| u.origin());
        self
    }

    /// Public addresses outside this machine's own networks only, without the owner's trusted
    /// hosts: for an address the owner neither typed nor saved.
    pub(crate) fn shared_station(mut self) -> Self {
        self.shared_station = true;
        self.public_only()
    }

    /// Keep a source's own address rule. A restricted source is also public only.
    pub fn for_source(mut self, source: TransportPolicy) -> Self {
        self.source = source;
        if source == TransportPolicy::Open {
            self
        } else {
            self.public_only()
        }
    }

    pub(crate) fn public_only(mut self) -> Self {
        self.trusted_hosts.clear();
        self.station = None;
        self.catalog = None;
        self.public_only = true;
        self
    }

    /// Whether a public-only fetch must not reach one of `addresses`.
    fn near(&self, addresses: &[SocketAddr]) -> bool {
        let own = (self.networks)();
        addresses.iter().any(|address| match (address.ip(), &own) {
            // Teredo carries the address of a device behind a home router.
            (IpAddr::V6(ip), _) if ip.segments()[..2] == [0x2001, 0] => true,
            // Without the list a neighbour cannot be told from the internet.
            (IpAddr::V6(_), None) => true,
            (IpAddr::V4(_), None) => false,
            (ip, Some(own)) => {
                own_networks::contains(own, ip)
                    || matches!(ip, IpAddr::V6(v6) if own_networks::embedded_v4(v6)
                        .is_some_and(|v4| own_networks::contains(own, v4)))
            }
        })
    }

    /// Vet one URL and return the addresses a connection may use.
    pub async fn vet(&self, url: &url::Url) -> Result<Vec<SocketAddr>, Refusal> {
        if self.shared_station && !burrata_providers::radio::guest_url(url.as_str()) {
            return Err(Refusal::Credentials);
        }
        if !self.source.allows(url) {
            return Err(Refusal::Destination);
        }
        let addresses = self.vet_destination(url).await?;
        if self.public_only && self.near(&addresses) {
            return Err(Refusal::Destination);
        }
        Ok(addresses)
    }

    async fn vet_destination(&self, url: &url::Url) -> Result<Vec<SocketAddr>, Refusal> {
        if !matches!(url.scheme(), "http" | "https") {
            return Err(Refusal::Scheme);
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(Refusal::Credentials);
        }
        let port = url.port_or_known_default().ok_or(Refusal::Url)?;
        let configured = (self.station.is_some()
            && url.host_str().map(host_key).as_ref() == self.station.as_ref())
            || self.catalog.as_ref() == Some(&url.origin());
        match url.host().ok_or(Refusal::Url)? {
            url::Host::Ipv4(ip) => self.literal(IpAddr::V4(ip), port, configured),
            url::Host::Ipv6(ip) => self.literal(IpAddr::V6(ip), port, configured),
            url::Host::Domain(domain) => {
                let domain = domain.trim_end_matches('.').to_ascii_lowercase();
                #[cfg(test)]
                if domain == TEST_HOST && TEST_SERVER.lock().unwrap().is_some() {
                    return Ok(vec![SocketAddr::from(([8, 8, 8, 8], port))]);
                }
                let addresses = self
                    .resolver
                    .resolve(&domain, port)
                    .await
                    .map_err(|_| Refusal::Dns)?;
                if addresses.is_empty() {
                    return Err(Refusal::Dns);
                }
                let trusted = configured || self.trusted_hosts.iter().any(|host| *host == domain);
                if !trusted && addresses.iter().any(|a| !is_public_address(a.ip())) {
                    return Err(Refusal::Destination);
                }
                Ok(addresses)
            }
        }
    }

    fn literal(&self, ip: IpAddr, port: u16, configured: bool) -> Result<Vec<SocketAddr>, Refusal> {
        if configured || is_public_address(ip) {
            Ok(vec![SocketAddr::new(ip, port)])
        } else {
            Err(Refusal::Destination)
        }
    }

    /// GET `url`, vetting and pinning every hop. The final response is
    /// returned whatever its status; the caller judges non-redirect statuses.
    pub async fn get(
        &self,
        url: &str,
        headers: &[(String, String)],
        range: Option<&str>,
    ) -> Result<reqwest::Response, Refusal> {
        let mut current = url::Url::parse(url).map_err(|_| Refusal::Url)?;
        let origin = current.origin();
        for _ in 0..=MAX_REDIRECTS {
            let addresses = self.vet(&current).await?;
            let mut builder = reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .read_timeout(Duration::from_secs(30))
                .redirect(reqwest::redirect::Policy::none())
                .no_proxy();
            if let Some(domain) = current.domain() {
                builder = builder.resolve_to_addrs(domain, &addresses);
            }
            #[cfg(test)]
            if current.domain() == Some(TEST_HOST) {
                if let Some((address, certificate)) = TEST_SERVER.lock().unwrap().clone() {
                    let root = reqwest::Certificate::from_pem(&certificate);
                    builder = builder
                        .resolve(TEST_HOST, address)
                        .add_root_certificate(root.map_err(|_| Refusal::Upstream)?);
                }
            }
            let client = builder.build().map_err(|_| Refusal::Upstream)?;
            let mut request = client.get(current.clone());
            if current.origin() == origin {
                for (name, value) in headers {
                    request = request.header(name.as_str(), value.as_str());
                }
            }
            if let Some(range) = range {
                request = request.header(reqwest::header::RANGE, range);
            }
            let response = request.send().await.map_err(|_| Refusal::Upstream)?;
            if !response.status().is_redirection() {
                return Ok(response);
            }
            // Only the original stream has public provenance.
            if self.shared_station {
                return Err(Refusal::Credentials);
            }
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or(Refusal::Upstream)?;
            current = current.join(location).map_err(|_| Refusal::Url)?;
        }
        Err(Refusal::TooManyRedirects)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::HashMap,
        sync::atomic::{AtomicUsize, Ordering},
    };

    struct Fake(HashMap<&'static str, Vec<IpAddr>>);

    #[async_trait]
    impl Resolve for Fake {
        async fn resolve(&self, host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
            self.0
                .get(host)
                .map(|ips| ips.iter().map(|ip| SocketAddr::new(*ip, port)).collect())
                .ok_or_else(|| io::Error::other("nxdomain"))
        }
    }

    fn policy(entries: &[(&'static str, &[&str])], trusted: &[&str]) -> NetPolicy {
        let map = entries
            .iter()
            .map(|(host, ips)| (*host, ips.iter().map(|ip| ip.parse().unwrap()).collect()))
            .collect();
        NetPolicy::new(
            Arc::new(Fake(map)),
            trusted.iter().map(|h| h.to_string()).collect(),
        )
    }

    /// A listener that counts connections and answers a fixed response.
    async fn server(response: String) -> (u16, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                counter.fetch_add(1, Ordering::SeqCst);
                let response = response.clone();
                tokio::spawn(async move {
                    let mut buffer = [0u8; 2048];
                    let _ = socket.read(&mut buffer).await;
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });
        (port, hits)
    }

    #[test]
    fn address_classes() {
        for denied in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.100.100.200",
            "0.0.0.0",
            "224.0.0.1",
            "198.18.0.1",
            "::1",
            "fe80::1",
            "fd00::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "2002:7f00:1::1",
            "64:ff9b::7f00:1",
            "2001:db8::1",
        ] {
            assert!(!is_public_address(denied.parse().unwrap()), "{denied}");
        }
        for allowed in ["8.8.8.8", "93.184.216.34", "2606:4700::1111"] {
            assert!(is_public_address(allowed.parse().unwrap()), "{allowed}");
        }
    }

    #[tokio::test]
    async fn schemes_credentials_and_private_answers_are_refused_without_connecting() {
        let (port, hits) = server("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".into()).await;
        let policy = policy(
            &[
                ("loop.test", &["127.0.0.1"]),
                ("mixed.test", &["8.8.8.8", "127.0.0.1"]),
            ],
            &[],
        );
        for url in [
            format!("http://loop.test:{port}/a"),
            format!("http://mixed.test:{port}/a"),
            format!("http://127.0.0.1:{port}/a"),
            format!("http://[::1]:{port}/a"),
            "http://169.254.169.254/latest/meta-data".to_string(),
            "file:///etc/passwd".to_string(),
            "ftp://8.8.8.8/x".to_string(),
            "http://user:pw@8.8.8.8/x".to_string(),
        ] {
            assert!(policy.get(&url, &[], None).await.is_err(), "{url}");
        }
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_redirect_to_a_private_destination_is_refused_at_the_hop() {
        let (secret_port, secret_hits) =
            server("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi".into()).await;
        let (port, hits) = server(format!(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{secret_port}/s\r\nContent-Length: 0\r\n\r\n"
        ))
        .await;
        // The first hop is an operator-trusted host, so it is allowed to
        // answer; the redirect target is a literal loopback address.
        let policy = policy(&[("first.test", &["127.0.0.1"])], &["first.test"]);
        let result = policy
            .get(&format!("http://first.test:{port}/x"), &[], None)
            .await;
        assert_eq!(result.err(), Some(Refusal::Destination));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(secret_hits.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn the_vetted_address_is_pinned_against_rebinding() {
        let (port, hits) = server("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok".into()).await;
        // The resolver answers once; a pinned client must not look again.
        let policy = policy(&[("pin.test", &["127.0.0.1"])], &["pin.test"]);
        let response = policy
            .get(&format!("http://pin.test:{port}/x"), &[], None)
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn saved_station_trust_is_limited_to_its_host() {
        let public = policy(&[("station.test", &["100.80.1.2"])], &[]);
        for host in ["192.168.0.10", "100.80.1.2", "station.test", "[fd00::1]"] {
            let url = url::Url::parse(&format!("http://{host}:8787/radio")).unwrap();
            let station = public.clone().for_station(url.as_str());
            assert!(station.vet(&url.join("next.ts").unwrap()).await.is_ok());
            assert!(public.vet(&url).await.is_err());
            // The same host's other port (an HLS origin) is the owner's too.
            assert!(station
                .vet(&url.join(&format!("http://{host}:8788/")).unwrap())
                .await
                .is_ok());
            // No other host gets the grant.
            let other = url::Url::parse("http://192.168.0.99:8787/").unwrap();
            assert!(station.vet(&other).await.is_err());
        }
    }

    #[tokio::test]
    async fn shared_station_redirects_must_also_be_unsigned() {
        let host = policy(&[("station.test", &["93.184.216.34"])], &[]);
        let signed = url::Url::parse("https://station.test/live?token=test").unwrap();
        assert!(host.vet(&signed).await.is_ok());
        let shared = host.shared_station();
        assert!(shared.vet(&signed).await.is_err());
        let private = url::Url::parse("https://station.test/live/alice/pass123/42.mp3").unwrap();
        assert!(shared.vet(&private).await.is_err());
    }

    #[tokio::test]
    async fn shared_stream_does_not_follow_an_unverified_redirect() {
        let (private, requests) =
            server("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".into()).await;
        let (public, hits) = server(format!(
            "HTTP/1.1 302 Found\r\nLocation: http://radio.example.org:{private}/alice\r\nContent-Length: 0\r\n\r\n"
        )).await;
        // Allow the loopback fixture so only the shared redirect rule can stop the request.
        let mut fixture = policy(
            &[("radio.example.org", &["127.0.0.1"])],
            &["radio.example.org"],
        );
        fixture.shared_station = true;
        let url = format!("http://radio.example.org:{public}/live");
        assert_eq!(
            fixture.get(&url, &[], None).await.err(),
            Some(Refusal::Credentials)
        );
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(requests.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_public_only_policy_drops_every_grant() {
        let names: &[(&str, &[&str])] = &[("station.test", &["100.80.1.2"])];
        let url = url::Url::parse("http://station.test:8787/radio").unwrap();
        for granted in [
            policy(names, &["station.test"]),
            policy(names, &[]).for_station(url.as_str()),
            policy(names, &[]).for_catalog_station(url.as_str()),
        ] {
            assert!(granted.vet(&url).await.is_ok());
            assert!(granted.public_only().vet(&url).await.is_err());
        }
    }

    #[tokio::test]
    async fn a_public_only_policy_refuses_the_hosts_own_networks() {
        fn home() -> Option<Vec<own_networks::Network>> {
            Some(vec![
                ("2a02:8071:1:2::10".parse().unwrap(), 64),
                ("93.184.216.34".parse().unwrap(), 32),
            ])
        }
        let near: &[(&str, &[&str])] = &[
            ("nas.test", &["2a02:8071:1:2::99"]),
            ("mixed.test", &["8.8.8.8", "2a02:8071:1:2::99"]),
        ];
        let vet = |networks: fn() -> Option<Vec<own_networks::Network>>, public_only, url: &str| {
            let mut policy = policy(near, &[]);
            policy.networks = networks;
            if public_only {
                policy = policy.public_only();
            }
            let url = url::Url::parse(url).unwrap();
            async move { policy.vet(&url).await.is_ok() }
        };
        for url in [
            "http://nas.test/",
            "http://mixed.test/",
            "http://[2a02:8071:1:2::10]:8000/",
            "http://93.184.216.34/",
            "http://[2002:5db8:d822::1]/",
            "http://[2001:0:4136:e378:8000:63bf:3fff:fdd2]/",
        ] {
            assert!(!vet(home, true, url).await, "{url}");
            assert!(vet(home, false, url).await, "the owner's own: {url}");
        }
        let far = "http://[2a02:8071:1:3::1]/";
        assert!(vet(home, true, far).await);
        assert!(!vet(|| None, true, far).await, "the networks are unknown");
        assert!(vet(|| None, true, "http://8.8.8.8/").await);
    }

    #[tokio::test]
    async fn catalog_station_trust_is_limited_to_its_exact_origin() {
        let public = policy(&[("station.test", &["100.80.1.2"])], &[]);
        for host in ["192.168.0.10", "100.80.1.2", "station.test"] {
            let url = url::Url::parse(&format!("http://{host}:8787/radio")).unwrap();
            let station = public.clone().for_catalog_station(url.as_str());
            assert!(station.vet(&url.join("next.ts").unwrap()).await.is_ok());
            for other in [
                format!("http://{host}:8788/"),
                format!("https://{host}:8787/"),
            ] {
                assert!(station
                    .vet(&url::Url::parse(&other).unwrap())
                    .await
                    .is_err());
            }
        }
    }

    #[tokio::test]
    async fn an_archive_source_stays_on_archive_org_at_every_hop() {
        let policy = policy(
            &[
                ("archive.org", &["8.8.8.8"]),
                ("ia801.us.archive.org", &["8.8.8.8"]),
                ("inside.archive.org", &["127.0.0.1"]),
                ("archive.org.example.com", &["8.8.8.8"]),
                ("example.com", &["8.8.8.8"]),
            ],
            &["inside.archive.org"],
        )
        .for_source(TransportPolicy::ArchiveOnly);
        for url in [
            "https://archive.org/download/a.mp3",
            "https://ia801.us.archive.org/1/a.mp3",
        ] {
            assert!(policy.vet(&url.parse().unwrap()).await.is_ok(), "{url}");
        }
        for url in [
            "http://ia801.us.archive.org/1/a.mp3",
            "https://ia801.us.archive.org:8443/1/a.mp3",
            "https://user@ia801.us.archive.org/1/a.mp3",
            "https://example.com/a.mp3",
            "https://archive.org.example.com/a.mp3",
            "https://8.8.8.8/a.mp3",
            "https://inside.archive.org/a.mp3",
        ] {
            assert!(policy.vet(&url.parse().unwrap()).await.is_err(), "{url}");
        }
    }

    /// The client the native engine uses: a first answer that looks fine must
    /// not let a later request of the same source leave archive.org.
    #[tokio::test]
    async fn a_restricted_client_does_not_follow_a_later_request_elsewhere() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (away_port, away) =
            server("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi".into()).await;
        let host = "ia801.us.archive.org";
        let certified = rcgen::generate_simple_self_signed(vec![host.to_owned()]).unwrap();
        let config = tokio_rustls::rustls::ServerConfig::builder_with_provider(Arc::new(
            tokio_rustls::rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![certified.cert.der().clone()],
            tokio_rustls::rustls::pki_types::PrivatePkcs8KeyDer::from(
                certified.key_pair.serialize_der(),
            )
            .into(),
        )
        .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let Ok(mut tls) = acceptor.accept(socket).await else {
                    continue;
                };
                let mut request = [0u8; 2048];
                let read = tls.read(&mut request).await.unwrap_or(0);
                // The first request is answered; a byte range is sent elsewhere.
                let ranged = String::from_utf8_lossy(&request[..read])
                    .to_ascii_lowercase()
                    .contains("\r\nrange:");
                let answer = if ranged {
                    format!("HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{away_port}/s\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".into()
                };
                let _ = tls.write_all(answer.as_bytes()).await;
                let _ = tls.shutdown().await;
            }
        });
        let client = burrata_providers::restrict_client!(
            reqwest,
            TransportPolicy::ArchiveOnly,
            reqwest::Client::builder()
        )
        .resolve(host, address)
        .add_root_certificate(
            reqwest::Certificate::from_pem(certified.cert.pem().as_bytes()).unwrap(),
        )
        .build()
        .unwrap();
        let url = format!("https://{host}:{}/a.mp3", address.port());
        let first = client.get(&url).send().await.unwrap();
        assert_eq!(first.text().await.unwrap(), "ok");
        let ranged = client.get(&url).header("range", "bytes=1-").send().await;
        assert!(ranged.is_err());
        // Plain HTTP is not even attempted.
        let plain = format!("http://127.0.0.1:{away_port}/s");
        assert!(client.get(plain).send().await.is_err());
        assert_eq!(away.load(Ordering::SeqCst), 0);
    }
}
