//! Pure Bandcamp URL validation.

use url::{Host, Url};

pub fn valid_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

pub fn validate_bandcamp_album_url(input: &str) -> Result<String, String> {
    let mut url = Url::parse(input).map_err(|_| "Invalid Bandcamp album or public playlist URL")?;
    let host = url.host_str().ok_or("Invalid Bandcamp album host")?;
    if url.scheme() != "https"
        || !host.ends_with(".bandcamp.com")
        || host == "bandcamp.com"
        || !host.split('.').all(valid_slug)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some_and(|port| port != 443)
    {
        return Err("Use an HTTPS artist-hosted Bandcamp album page".into());
    }
    let segments: Vec<_> = url
        .path_segments()
        .map(|segments| segments.filter(|segment| !segment.is_empty()).collect())
        .unwrap_or_default();
    // Album slugs derive from release titles and can exceed the short slug
    // limit used for provider IDs and host labels.
    if segments.len() != 2
        || segments[0] != "album"
        || segments[1].len() > 2048
        || !segments[1]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err("Bandcamp Discover cards must link to artist-hosted album pages".into());
    }
    url.set_query(None);
    url.set_fragment(None);
    Ok(url.to_string())
}

/// Validate a Bandcamp artist route without resolving a caller-supplied
/// custom domain. Those domains require separate first-party verification.
pub fn native_artist_origin(input: &str) -> Option<Url> {
    let mut url = Url::parse(input).ok()?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !matches!(url.path(), "/" | "/music" | "/music/")
    {
        return None;
    }
    let Host::Domain(host) = url.host()? else {
        return None;
    };
    let subdomain = host.strip_suffix(".bandcamp.com")?;
    if subdomain.is_empty()
        || subdomain.len() > 63
        || subdomain.starts_with('-')
        || subdomain.ends_with('-')
        || subdomain.starts_with("xn--")
        || !subdomain
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        || matches!(
            subdomain,
            "www" | "daily" | "api" | "discover" | "blog" | "help" | "support" | "get"
        )
    {
        return None;
    }
    url.set_path("/");
    url.set_query(None);
    url.set_fragment(None);
    Some(url)
}
