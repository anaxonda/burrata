use crate::artists::ArtistRef;
use serde::Serialize;
use url::Url;

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum EntityKind {
    Track,
    Artist,
    Release,
    ReleaseGroup,
    Playlist,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EntityReference {
    kind: EntityKind,
    #[serde(flatten)]
    identity: ArtistRef,
}

enum Target {
    Reference(EntityReference),
    BandcampPage(Url, String),
}

fn reference(kind: EntityKind, provider: &str, id: impl Into<String>) -> Target {
    Target::Reference(EntityReference {
        kind,
        identity: ArtistRef {
            provider: provider.into(),
            id: id.into(),
        },
    })
}

fn video_id(id: &str) -> bool {
    id.len() == 11 && youtube_id(id)
}

fn youtube_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn positive_id(id: &str) -> bool {
    id.parse::<u64>()
        .is_ok_and(|value| value > 0 && value.to_string() == id)
}

fn spotify(kind: &str, id: &str) -> Option<Target> {
    let kind = match kind {
        "track" => EntityKind::Track,
        "artist" => EntityKind::Artist,
        "album" => EntityKind::Release,
        "playlist" => EntityKind::Playlist,
        _ => return None,
    };
    crate::spotify_catalog_identity::valid_spotify_id(id).then(|| reference(kind, "spotify", id))
}

fn musicbrainz(kind: &str, id: &str) -> Option<Target> {
    let kind = match kind {
        "recording" => EntityKind::Track,
        "artist" => EntityKind::Artist,
        "release" => EntityKind::Release,
        "release-group" => EntityKind::ReleaseGroup,
        _ => return None,
    };
    let uuid = uuid::Uuid::parse_str(id).ok()?.to_string();
    uuid.eq_ignore_ascii_case(id)
        .then(|| reference(kind, "musicbrainz", uuid))
}

fn discogs(kind: &str, id: &str) -> Option<Target> {
    let kind = match kind {
        "artist" => EntityKind::Artist,
        "release" => EntityKind::Release,
        "master" => EntityKind::ReleaseGroup,
        _ => return None,
    };
    positive_id(id).then(|| reference(kind, "discogs", id))
}

fn youtube(kind: &str, id: &str) -> Option<Target> {
    Some(match kind {
        "track" | "video" if video_id(id) => reference(EntityKind::Track, "youtube", id),
        "playlist" if youtube_id(id) => reference(EntityKind::Playlist, "youtube", id),
        "channel" | "artist" if id.len() == 24 && id.starts_with("UC") && youtube_id(id) => {
            reference(EntityKind::Artist, "youtube-music", id)
        }
        "album" if id.starts_with("MPRE") && youtube_id(id) => {
            reference(EntityKind::Release, "youtube-music", id)
        }
        _ => return None,
    })
}

fn bandcamp_identifier(kind: &str, id: &str) -> Option<Target> {
    match kind {
        "track" if positive_id(id) => Some(reference(EntityKind::Track, "bandcamp", id)),
        "album" if positive_id(id) => Some(reference(
            EntityKind::Release,
            "bandcamp",
            format!("album:{id}"),
        )),
        _ => None,
    }
}

fn typed_identifier(input: &str) -> Option<Target> {
    let (provider, value) = input.split_once(':')?;
    if matches!(provider, "youtube" | "youtube-music") && video_id(value) {
        return youtube("track", value);
    }
    // Existing Burrata track keys are also unambiguous.
    if !value.contains(':') {
        return match provider {
            "spotify" => spotify("track", value),
            "bandcamp" => bandcamp_identifier("track", value),
            _ => None,
        };
    }
    let (kind, id) = value.split_once(':')?;
    match provider {
        "spotify" => spotify(kind, id),
        "musicbrainz" => musicbrainz(kind, id),
        "discogs" => discogs(kind, id),
        "youtube" | "youtube-music" => youtube(kind, id),
        "bandcamp" => bandcamp_identifier(kind, id),
        _ => None,
    }
}

fn query_id<'a>(url: &'a Url, name: &str) -> Option<std::borrow::Cow<'a, str>> {
    let mut matching = url.query_pairs().filter(|(key, _)| key == name);
    let (_, value) = matching.next()?;
    matching.next().is_none().then_some(value)
}

fn from_url(input: &str) -> Option<Target> {
    let mut url = Url::parse(input).ok()?;
    if !matches!(url.scheme(), "https" | "http")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let host = url.host_str()?;
    let path = url.path().strip_prefix('/')?.trim_end_matches('/');
    let segments = path.split('/').collect::<Vec<_>>();
    match (host, segments.as_slice()) {
        ("open.spotify.com", [kind, id]) => spotify(kind, id),
        ("open.spotify.com", [locale, kind, id]) if locale.starts_with("intl-") => {
            spotify(kind, id)
        }
        ("musicbrainz.org" | "www.musicbrainz.org", [kind, id]) => musicbrainz(kind, id),
        ("discogs.com" | "www.discogs.com", [kind, slug]) => discogs(kind, slug.split('-').next()?),
        ("youtu.be" | "www.youtu.be", [id]) => youtube("video", id),
        ("youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com", ["watch"]) => {
            youtube("video", &query_id(&url, "v")?)
        }
        (
            "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com",
            ["playlist"],
        ) => youtube("playlist", &query_id(&url, "list")?),
        ("youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com", [kind, id]) => {
            match *kind {
                "shorts" | "live" | "embed" => youtube("video", id),
                "channel" => youtube("channel", id),
                "browse" if host == "music.youtube.com" => youtube("album", id),
                _ => None,
            }
        }
        (host, _) if host.ends_with(".bandcamp.com") => {
            if let Some(origin) = crate::bandcamp_artist_http::native_artist_origin(input) {
                return Some(reference(
                    EntityKind::Artist,
                    "bandcamp",
                    origin.origin().ascii_serialization(),
                ));
            }
            let [kind, _] = segments.as_slice() else {
                return None;
            };
            let kind = kind.to_string();
            url = match kind.as_str() {
                "track" => crate::bandcamp::validate_track_page_url(input).ok()?,
                "album" => {
                    Url::parse(&crate::collection_sources::validate_bandcamp_album_url(input).ok()?)
                        .ok()?
                }
                _ => return None,
            };
            crate::bandcamp_artist_http::native_artist_origin(&url.origin().ascii_serialization())?;
            url.set_query(None);
            url.set_fragment(None);
            Some(Target::BandcampPage(url, kind))
        }
        _ => None,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ResolveError {
    Unsupported,
    LookupFailed,
}

pub(crate) async fn resolve(input: &str) -> Result<EntityReference, ResolveError> {
    let input = input.trim();
    let target = if input.contains("://") {
        from_url(input)
    } else if video_id(input) {
        youtube("video", input)
    } else {
        typed_identifier(input)
    }
    .ok_or(ResolveError::Unsupported)?;
    match target {
        Target::Reference(reference) => Ok(reference),
        Target::BandcampPage(url, kind) => {
            // The native provider validates public DNS and limits redirects to the
            // approved artist origin. No search or secondary catalog read.
            let origin = url.clone();
            let (_, html) = tokio::time::timeout(
                std::time::Duration::from_secs(6),
                crate::bandcamp_artist_http::fetch_public_html(url, &[origin]),
            )
            .await
            .map_err(|_| ResolveError::LookupFailed)?
            .map_err(|_| ResolveError::LookupFailed)?;
            let id = bandcamp_page_id(&html, &kind).ok_or(ResolveError::LookupFailed)?;
            match bandcamp_identifier(&kind, &id.to_string()) {
                Some(Target::Reference(reference)) => Ok(reference),
                _ => Err(ResolveError::LookupFailed),
            }
        }
    }
}

fn bandcamp_page_id(html: &str, kind: &str) -> Option<u64> {
    let data = crate::collection_sources::extract_tralbum_data(html)?;
    let current = &data["current"];
    (current["type"].as_str()? == kind)
        .then_some(current["id"].as_u64()?)
        .filter(|id| *id > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn exact_references_reuse_catalog_ids_without_network() {
        for (input, provider, kind, id) in [
            (
                "https://open.spotify.com/intl-fr/album/0123456789ABCDEFGHIJKL?si=hidden",
                "spotify",
                "release",
                "0123456789ABCDEFGHIJKL",
            ),
            (
                "spotify:track:0123456789ABCDEFGHIJKL",
                "spotify",
                "track",
                "0123456789ABCDEFGHIJKL",
            ),
            (
                "https://music.youtube.com/watch?v=abcDEF12345&list=PLtitle",
                "youtube",
                "track",
                "abcDEF12345",
            ),
            (
                "https://youtu.be/abcDEF12345?t=8",
                "youtube",
                "track",
                "abcDEF12345",
            ),
            (
                "https://music.youtube.com/browse/MPREexample",
                "youtube-music",
                "release",
                "MPREexample",
            ),
            (
                "https://musicbrainz.org/release-group/79ABABA8-3A90-4A31-B7CE-22C477F28F80",
                "musicbrainz",
                "releaseGroup",
                "79ababa8-3a90-4a31-b7ce-22c477f28f80",
            ),
            (
                "https://www.discogs.com/release/123-Mix",
                "discogs",
                "release",
                "123",
            ),
            (
                "https://example-band.bandcamp.com/music",
                "bandcamp",
                "artist",
                "https://example-band.bandcamp.com",
            ),
            ("bandcamp:album:123", "bandcamp", "release", "album:123"),
        ] {
            assert_eq!(
                serde_json::to_value(resolve(input).await.unwrap()).unwrap(),
                json!({"kind":kind,"provider":provider,"id":id})
            );
        }
    }

    #[tokio::test]
    async fn ambiguous_invalid_or_unapproved_inputs_do_not_fetch() {
        for input in [
            "0123456789ABCDEFGHIJKL",
            "123",
            "https://youtube.com/watch?v=abcDEF12345&v=abcDEF12346",
            "https://open.spotify.com@localhost/track/0123456789ABCDEFGHIJKL",
            "https://spotify.com.example.invalid/track/0123456789ABCDEFGHIJKL",
            "https://open.spotify.com:444/track/0123456789ABCDEFGHIJKL",
            "https://example-band.bandcamp.com/merch/item",
            "https://example-band.bandcamp.com.example.invalid/album/item",
        ] {
            assert_eq!(
                resolve(input).await.unwrap_err(),
                ResolveError::Unsupported,
                "{input}"
            );
        }
    }

    #[test]
    fn bandcamp_uses_provider_confirmed_page_type_and_id() {
        let html = r#"<div data-tralbum='{&quot;current&quot;:{&quot;type&quot;:&quot;album&quot;,&quot;id&quot;:99},&quot;trackinfo&quot;:[{&quot;track_id&quot;:42}]}'></div>"#;
        assert_eq!(bandcamp_page_id(html, "album"), Some(99));
        assert_eq!(bandcamp_page_id(html, "track"), None);
        assert!(matches!(
            from_url("https://example-band.bandcamp.com/album/item"),
            Some(Target::BandcampPage(..))
        ));
    }
}
