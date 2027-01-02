//! Pure source-URL validation and YouTube video-id parsing.

pub fn host_matches(host: &str, domain: &str) -> bool {
    host == domain || host.ends_with(&format!(".{domain}"))
}

pub fn validate_source_url(raw: &str, provider: &str) -> Result<url::Url, String> {
    let url = url::Url::parse(raw).map_err(|_| "Invalid source URL".to_string())?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some_and(|p| p != 443)
    {
        return Err("Sources must use public HTTPS URLs without credentials".into());
    }
    let host = url.host_str().ok_or("Missing source hostname")?;
    if host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.parse::<std::net::IpAddr>().is_ok()
        || !host.contains('.')
    {
        return Err("Local and IP-literal source URLs are not supported".into());
    }
    let allowed = match provider {
        "youtube" => host_matches(host, "youtube.com") || host == "youtu.be",
        "soundcloud" => host_matches(host, "soundcloud.com"),
        "bandcamp" => host_matches(host, "bandcamp.com"),
        "direct" => true,
        "monochrome" => host == "tracks.monochrome.st",
        // The concert page; the audio's address is looked up and checked when fetched.
        "relisten" => host == "relisten.net",
        _ => false,
    };
    if !allowed {
        return Err("Source host does not match the acquisition provider".into());
    }
    Ok(url)
}

pub fn youtube_video_id(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw).ok()?;
    if !url.username().is_empty()
        || url.password().is_some()
        || !matches!(url.scheme(), "http" | "https")
    {
        return None;
    }
    let host = url.host_str()?;
    let id = if matches!(
        host,
        "youtube.com" | "www.youtube.com" | "music.youtube.com"
    ) {
        url.query_pairs()
            .find_map(|(key, value)| (key == "v").then(|| value.into_owned()))?
    } else if matches!(host, "youtu.be" | "www.youtu.be") {
        url.path_segments()?.next()?.to_owned()
    } else {
        return None;
    };
    if id.len() != 11
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    {
        return None;
    }
    Some(id)
}
