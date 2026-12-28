//! Which addresses may be handed to someone who is not the host.
//!
//! A positive rule: instead of listing the names a key can travel under, an
//! address is shareable only when nothing in it could be one: https, a public
//! host, no user info, no fragment and no query beyond the public id of a few
//! known hosts.

use std::net::IpAddr;

pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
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
        IpAddr::V6(v) => {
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

/// An https address on the public internet with no user info.
fn public_https(raw: &str) -> Option<url::Url> {
    let url = url::Url::parse(raw).ok()?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let public = match url.host()? {
        url::Host::Domain(name) => {
            let name = name.trim_end_matches('.');
            name.contains('.')
                && ![
                    ".local",
                    ".localhost",
                    ".lan",
                    ".internal",
                    ".home.arpa",
                    ".ts.net",
                ]
                .iter()
                .any(|private| name.ends_with(private))
        }
        url::Host::Ipv4(ip) => is_public_ip(ip.into()),
        url::Host::Ipv6(ip) => is_public_ip(ip.into()),
    };
    public.then_some(url)
}

/// The query names that are a public id on this host and nothing else.
fn public_id_names(host: &str) -> &'static [&'static str] {
    match host {
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" => &["v", "list"],
        "music.apple.com" | "itunes.apple.com" => &["i"],
        _ => &[],
    }
}

/// The page or listing address a guest may be given. On a host with a public id
/// in the query the other names are dropped; any other query or a fragment
/// leaves the address out.
pub fn shareable_link(raw: &str) -> Option<String> {
    let mut url = public_https(raw)?;
    if url.fragment().is_some() {
        return None;
    }
    if url.query().is_none() {
        return Some(raw.to_owned());
    }
    let names = public_id_names(url.host_str()?);
    let pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    let kept: Vec<&(String, String)> = pairs
        .iter()
        .filter(|(name, _)| names.contains(&name.as_str()))
        .collect();
    if kept.is_empty() {
        return None;
    }
    if kept.len() == pairs.len() {
        return Some(raw.to_owned());
    }
    url.query_pairs_mut().clear().extend_pairs(kept);
    Some(url.into())
}

/// The cover address a guest may be given. Video thumbnails work without their
/// query, so it is dropped there; elsewhere a query leaves the cover out.
pub fn shareable_art(raw: &str) -> Option<String> {
    let mut url = public_https(raw)?;
    if url.fragment().is_some() {
        return None;
    }
    if url.query().is_none() {
        return Some(raw.to_owned());
    }
    if !matches!(url.host_str(), Some("i.ytimg.com" | "img.youtube.com")) {
        return None;
    }
    url.set_query(None);
    Some(url.into())
}

/// The public cover services of the catalogs songs are saved from.
const COVER_HOSTS: &[&str] = &[
    "coverartarchive.org",
    "yt3.googleusercontent.com",
    "lh3.googleusercontent.com",
    "yt3.ggpht.com",
    "ytimg.com",
    "scdn.co",
    "spotifycdn.com",
    "bcbits.com",
    "sndcdn.com",
    "dzcdn.net",
    "mzstatic.com",
    "discogs.com",
    "monochrome.st",
    "traxsource.com",
    "beatport.com",
    "radioparadise.com",
];

/// The cover of a song the host saved: only from a known public cover service,
/// so a guest never learns the address of a server of the host's own.
pub fn catalog_art(raw: &str) -> Option<String> {
    let shared = shareable_art(raw)?;
    let url = url::Url::parse(&shared).ok()?;
    let host = url.host_str()?;
    COVER_HOSTS
        .iter()
        .any(|known| {
            host.strip_suffix(known)
                .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
        })
        .then_some(shared)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_song_shares_only_the_cover_of_a_public_service() {
        for (raw, shared) in [
            (
                "https://yt3.googleusercontent.com/abc=w120-h120-l90-rj",
                Some("https://yt3.googleusercontent.com/abc=w120-h120-l90-rj"),
            ),
            (
                "https://i.ytimg.com/vi/abcdefghijk/hq720.jpg?sqp=x&rs=y",
                Some("https://i.ytimg.com/vi/abcdefghijk/hq720.jpg"),
            ),
            (
                "https://coverartarchive.org/release/1/front-250",
                Some("https://coverartarchive.org/release/1/front-250"),
            ),
            ("https://music.example.com/Items/1/Images/Primary", None),
            ("https://notscdn.co/a.jpg", None),
            ("https://i.scdn.co.example.com/a.jpg", None),
            ("https://i.scdn.co/a.jpg?key=hidden", None),
            ("http://i.scdn.co/a.jpg", None),
            ("https://me:pw@i.scdn.co/a.jpg", None),
            ("file:///music/cover.jpg", None),
        ] {
            assert_eq!(catalog_art(raw).as_deref(), shared, "{raw}");
        }
    }

    #[test]
    fn an_address_is_shared_only_when_nothing_in_it_can_be_a_key() {
        for name in [
            "key",
            "api_key",
            "apikey",
            "password",
            "x-plex-token",
            "X-Plex-Token",
            "anything",
        ] {
            let raw = format!("https://files.example.test/a.flac?{name}=hidden");
            assert_eq!(shareable_link(&raw), None, "{raw}");
            assert_eq!(shareable_art(&raw), None, "{raw}");
        }
        for raw in [
            "http://files.example.test/a.jpg",
            "https://me:pw@files.example.test/a.jpg",
            "https://files.example.test/a.jpg#hidden",
            "https://nas.local/a.jpg",
            "https://nas/a.jpg",
            "https://192.168.1.2/a.jpg",
            "/srv/a.jpg",
        ] {
            assert_eq!(shareable_link(raw), None, "{raw}");
            assert_eq!(shareable_art(raw), None, "{raw}");
        }
        for raw in [
            "https://covers.example.test/public.jpg",
            "https://www.youtube.com/watch?v=abc",
            "https://music.youtube.com/playlist?list=PL1",
            "https://music.apple.com/us/album/x/1?i=2",
        ] {
            assert_eq!(shareable_link(raw).as_deref(), Some(raw));
        }
        assert_eq!(
            shareable_link("https://www.youtube.com/watch?v=abc&key=hidden").as_deref(),
            Some("https://www.youtube.com/watch?v=abc")
        );
        assert_eq!(
            shareable_art("https://i.ytimg.com/vi/abc/hq720.jpg?sqp=x&rs=y").as_deref(),
            Some("https://i.ytimg.com/vi/abc/hq720.jpg")
        );
    }
}
