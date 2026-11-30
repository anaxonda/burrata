//! Reverse artist lookup using explicit MusicBrainz URL relationships.
//! Names only find candidates; they never establish identity.
use crate::artists::{ArtistCredentials, ArtistRef, ArtistService};
use futures_util::{stream, StreamExt};
use std::time::Duration;
use url::Url;

const CROSSWALK_CACHE: &str = "artists.catalog-identity.provider-mbid.v1";
const CROSSWALK_CACHE_TTL_SECONDS: u64 = 30 * 24 * 60 * 60;

fn matches_artist_link(artist: &ArtistRef, value: &str) -> bool {
    let Ok(url) = Url::parse(value) else {
        return false;
    };
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return false;
    }
    let path = url.path().trim_end_matches('/');
    match artist.provider.as_str() {
        "spotify" => {
            url.host_str() == Some("open.spotify.com")
                && path.strip_prefix("/artist/") == Some(artist.id.as_str())
        }
        "youtube-music" => {
            url.host_str() == Some("music.youtube.com")
                && path.strip_prefix("/channel/") == Some(artist.id.as_str())
        }
        // Monochrome and Tidal IDs are separate namespaces unless a verified
        // mapping establishes otherwise. Never infer one from equal digits.
        "monochrome" => {
            matches!(
                url.host_str(),
                Some("tracks.monochrome.st" | "monochrome.tf" | "monochrome.samidy.com")
            ) && path.strip_prefix("/artists/") == Some(artist.id.as_str())
        }
        "discogs" => {
            matches!(url.host_str(), Some("discogs.com" | "www.discogs.com"))
                && path
                    .strip_prefix("/artist/")
                    .and_then(|id| id.split('-').next())
                    == Some(artist.id.as_str())
        }
        _ => false,
    }
}

/// Reuse only mappings previously verified by an exact MusicBrainz URL
/// relationship. The cache is provider-scoped and expires so changed catalog
/// relations can be picked up without retaining user query text.
pub(crate) fn cached_musicbrainz(
    store: &crate::storage::Store,
    artist: &ArtistRef,
) -> Option<ArtistRef> {
    cached_musicbrainz_relation(store, artist).map(|(musicbrainz, _)| musicbrainz)
}

pub(crate) fn cached_musicbrainz_relation(
    store: &crate::storage::Store,
    artist: &ArtistRef,
) -> Option<(ArtistRef, String)> {
    if !matches!(
        artist.provider.as_str(),
        "spotify" | "youtube-music" | "monochrome" | "discogs"
    ) || artist.id.is_empty()
        || artist.id.len() > 2048
    {
        return None;
    }
    let key = format!("{}:{}", artist.provider, artist.id);
    let cached = store.get_provider_cache(CROSSWALK_CACHE, &key).ok()??;
    let id = cached["musicbrainzArtistId"].as_str()?;
    let source_url = cached["sourceUrl"].as_str()?;
    if cached["version"] != 1
        || cached["provider"].as_str() != Some(artist.provider.as_str())
        || cached["providerArtistId"].as_str() != Some(artist.id.as_str())
        || !crate::spotify_mb_crosswalk::valid_mbid(id)
        || !matches_artist_link(artist, source_url)
    {
        return None;
    }
    Some((
        ArtistRef {
            provider: "musicbrainz".into(),
            id: id.to_owned(),
        },
        source_url.to_owned(),
    ))
}

/// Save only the exact URL relation that proved a unique MusicBrainz artist.
pub(crate) fn cache_verified_musicbrainz(
    store: &crate::storage::Store,
    artist: &ArtistRef,
    musicbrainz_id: &str,
    source_url: &str,
) {
    if !matches!(
        artist.provider.as_str(),
        "spotify" | "youtube-music" | "monochrome" | "discogs"
    ) || artist.id.is_empty()
        || artist.id.len() > 2048
        || !crate::spotify_mb_crosswalk::valid_mbid(musicbrainz_id)
        || !matches_artist_link(artist, source_url)
    {
        return;
    }
    let key = format!("{}:{}", artist.provider, artist.id);
    let payload = serde_json::json!({
        "version": 1,
        "provider": artist.provider,
        "providerArtistId": artist.id,
        "musicbrainzArtistId": musicbrainz_id,
        "sourceUrl": source_url,
    });
    let _ = store.set_provider_cache(CROSSWALK_CACHE, &key, &payload, CROSSWALK_CACHE_TTL_SECONDS);
}

pub(crate) fn verified_relation_url(artist: &ArtistRef, links: &[String]) -> Option<String> {
    let matches = links
        .iter()
        .filter(|link| matches_artist_link(artist, link.as_str()))
        .collect::<Vec<_>>();
    (matches.len() == 1).then(|| matches[0].clone())
}

/// Returns an unambiguous MusicBrainz artist only when its own URL relations
/// identify `artist`. A timeout or missing relationship is retryable on next use.
pub(crate) async fn lookup(
    service: &ArtistService,
    artist: &ArtistRef,
    name: &str,
) -> Vec<ArtistRef> {
    let name = name.trim();
    if name.is_empty()
        || name.chars().count() > 120
        || artist.id.is_empty()
        || !matches!(
            artist.provider.as_str(),
            "spotify" | "youtube-music" | "monochrome" | "discogs"
        )
    {
        return vec![];
    }
    let Ok(Ok(page)) = tokio::time::timeout(
        Duration::from_secs(4),
        service.search_artists_for("musicbrainz", name, 1, 8, &ArtistCredentials::default()),
    )
    .await
    else {
        return vec![];
    };
    let checks = stream::iter(page.results.into_iter().map(|row| async move {
        let candidate = row.artist;
        let links = service.catalog_artist_identity_links(&candidate).await?;
        let direct = links.iter().any(|link| matches_artist_link(artist, link));
        let expanded = if !direct && artist.provider == "youtube-music" {
            expand_youtube_links(&links).await
        } else {
            vec![]
        };
        Ok::<_, String>(
            (direct
                || expanded
                    .iter()
                    .any(|link| matches_artist_link(artist, link)))
            .then_some(candidate),
        )
    }))
    .buffer_unordered(4)
    .collect::<Vec<_>>();
    // Do not accept a partial result: another candidate might prove ambiguity.
    let Ok(matches) = tokio::time::timeout(Duration::from_secs(12), checks).await else {
        return vec![];
    };
    let Ok(matches) = matches.into_iter().collect::<Result<Vec<_>, _>>() else {
        return vec![];
    };
    let mut matches: Vec<_> = matches.into_iter().flatten().collect();
    matches.sort_by(|a, b| a.id.cmp(&b.id));
    matches.dedup_by(|a, b| a.id == b.id && a.provider == b.provider);
    if matches.len() == 1 {
        matches
    } else {
        vec![]
    }
}

/// Typed, browseable provider identities from exact MusicBrainz relations.
pub(crate) fn linked_artist_refs(links: &[String]) -> Vec<ArtistRef> {
    let mut refs = Vec::new();
    for value in links {
        let Ok(url) = Url::parse(value) else { continue };
        if url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
        {
            continue;
        }
        let parts: Vec<_> = url.path().trim_end_matches('/').split('/').collect();
        let parsed = match (url.host_str(), parts.as_slice()) {
            (Some("open.spotify.com"), ["", "artist", id])
                if id.len() == 22 && id.chars().all(|c| c.is_ascii_alphanumeric()) =>
            {
                Some(("spotify", *id))
            }
            (Some("music.youtube.com"), ["", "channel", id])
                if crate::youtube_music::catalog::valid_artist_id(id) =>
            {
                Some(("youtube-music", *id))
            }
            (
                Some("tracks.monochrome.st" | "monochrome.tf" | "monochrome.samidy.com"),
                ["", "artists", id],
            ) if !id.is_empty()
                && id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') =>
            {
                Some(("monochrome", *id))
            }
            (Some("discogs.com" | "www.discogs.com"), ["", "artist", id]) => id
                .split('-')
                .next()
                .filter(|id| id.parse::<u64>().is_ok_and(|n| n > 0))
                .map(|id| ("discogs", id)),
            _ => None,
        };
        if let Some((provider, id)) = parsed {
            let artist = ArtistRef {
                provider: provider.into(),
                id: id.into(),
            };
            if !refs.contains(&artist) {
                refs.push(artist);
            }
        }
    }
    refs
}

/// Expand only explicit, typed MusicBrainz YouTube channel relations through
/// the provider's own artist header. Other URLs and names are never probes.
pub(crate) async fn expand_youtube_links(links: &[String]) -> Vec<String> {
    let mut channels = std::collections::BTreeSet::new();
    for link in links {
        let Ok(url) = Url::parse(link) else { continue };
        if url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
            || !matches!(
                url.host_str(),
                Some("youtube.com" | "www.youtube.com" | "music.youtube.com")
            )
        {
            continue;
        }
        let Some(id) = url.path().trim_end_matches('/').strip_prefix("/channel/") else {
            continue;
        };
        if crate::youtube_music::catalog::valid_artist_id(id) {
            channels.insert(id.to_owned());
        }
    }
    let tasks = stream::iter(channels.into_iter().map(|id| async move {
        youtube_music_from_channel(&id)
            .await
            .map(|artist| format!("https://music.youtube.com/channel/{}", artist.id))
    }))
    .buffer_unordered(2)
    .collect::<Vec<_>>();
    tokio::time::timeout(Duration::from_millis(2500), tasks)
        .await
        .unwrap_or_default()
        .into_iter()
        .flatten()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn relationships_require_exact_typed_provider_ids() {
        let artist = ArtistRef {
            provider: "spotify".into(),
            id: "123".into(),
        };
        assert!(matches_artist_link(
            &artist,
            "https://open.spotify.com/artist/123?si=x"
        ));
        assert!(!matches_artist_link(
            &artist,
            "https://open.spotify.com/artist/1234"
        ));
        assert!(!matches_artist_link(
            &artist,
            "https://evil.example/artist/123"
        ));
        assert!(!matches_artist_link(
            &artist,
            "https://open.spotify.com/album/123"
        ));
        let mono = ArtistRef {
            provider: "monochrome".into(),
            id: "123".into(),
        };
        assert!(!matches_artist_link(&mono, "https://tidal.com/artist/123"));
        assert!(matches_artist_link(
            &mono,
            "https://tracks.monochrome.st/artists/123"
        ));
    }
    #[test]
    fn generic_profiles_and_channels_are_not_browseable_artist_refs() {
        // Profile and channel URLs can identify labels or uploaders; the URL
        // relation alone does not establish a browseable artist identity.
        let links = [
            "https://artist.bandcamp.com/",
            "https://label.bandcamp.com/music",
            "https://soundcloud.com/artist",
            "https://soundcloud.com/search",
            "https://www.youtube.com/channel/UC-XWcJGMTGq9Id_qGeSHA9A",
            "https://youtube.com/@uploader",
            "https://tidal.com/artist/123",
            "https://artist.bandcamp.com.evil.test/",
            "https://user@soundcloud.com/artist",
        ]
        .map(str::to_owned);
        assert!(linked_artist_refs(&links).is_empty());
        let mono = ArtistRef {
            provider: "monochrome".into(),
            id: "123".into(),
        };
        assert!(!matches_artist_link(&mono, "https://tidal.com/artist/123"));
    }

    #[test]
    fn provider_mbid_cache_is_bound_to_exact_provider_identity_and_url_proof() {
        let store = crate::storage::Store::open(std::path::Path::new(":memory:")).unwrap();
        let spotify = ArtistRef {
            provider: "spotify".into(),
            id: "0123456789012345678901".into(),
        };
        let mbid = "00000000-0000-4000-8000-000000000009";
        let url = "https://open.spotify.com/artist/0123456789012345678901";
        cache_verified_musicbrainz(&store, &spotify, mbid, url);
        assert_eq!(
            cached_musicbrainz(&store, &spotify).map(|ref_| ref_.id),
            Some(mbid.into())
        );
        let other = ArtistRef {
            provider: "spotify".into(),
            id: "1123456789012345678901".into(),
        };
        assert!(cached_musicbrainz(&store, &other).is_none());
        let mono = ArtistRef {
            provider: "monochrome".into(),
            id: spotify.id.clone(),
        };
        cache_verified_musicbrainz(&store, &mono, mbid, url);
        assert!(cached_musicbrainz(&store, &mono).is_none());
    }

    #[test]
    fn expanded_youtube_music_identity_can_be_cached_after_channel_verification() {
        let store = crate::storage::Store::open(std::path::Path::new(":memory:")).unwrap();
        let youtube_music = ArtistRef {
            provider: "youtube-music".into(),
            id: "UC_x5XG1OV2P6uZZ5FSM9Ttw".into(),
        };
        let musicbrainz_id = "00000000-0000-4000-8000-000000000010";
        // This URL is emitted only after the linked YouTube channel's artist
        // header reports the matching share-entity channel ID.
        let expanded_link = "https://music.youtube.com/channel/UC_x5XG1OV2P6uZZ5FSM9Ttw";
        assert_eq!(
            verified_relation_url(&youtube_music, &[expanded_link.to_owned()]).as_deref(),
            Some(expanded_link),
        );
        cache_verified_musicbrainz(&store, &youtube_music, musicbrainz_id, expanded_link);
        assert_eq!(
            cached_musicbrainz(&store, &youtube_music).map(|artist| artist.id),
            Some(musicbrainz_id.into()),
        );
    }
}

// The artist header pairs its subscription channel with its own share entity.
// Decode only the expected protobuf field 3 (length-delimited 24-byte channel
// ID); arbitrary browse IDs in recommendations and credits are not evidence.
fn youtube_music_header_identity(body: &serde_json::Value, channel: &str) -> Option<ArtistRef> {
    use base64::Engine as _;
    let header = body.pointer("/header/musicImmersiveHeaderRenderer")?;
    if header
        .pointer("/subscriptionButton/subscribeButtonRenderer/channelId")?
        .as_str()?
        != channel
    {
        return None;
    }
    let items = header.pointer("/menu/menuRenderer/items")?.as_array()?;
    let mut ids = Vec::new();
    for item in items {
        let Some(encoded) = item.pointer("/menuNavigationItemRenderer/navigationEndpoint/shareEntityEndpoint/serializedShareEntity").and_then(|v| v.as_str()) else { continue };
        let encoded = encoded.replace("%3D", "=").replace("%3d", "=");
        let Ok(bytes) = base64::engine::general_purpose::URL_SAFE.decode(encoded) else {
            continue;
        };
        if bytes.len() != 26 || bytes[0] != 0x1a || bytes[1] != 24 {
            continue;
        }
        let Ok(id) = std::str::from_utf8(&bytes[2..]) else {
            continue;
        };
        if crate::youtube_music::catalog::valid_artist_id(id) {
            ids.push(id.to_owned());
        }
    }
    ids.sort();
    ids.dedup();
    (ids.len() == 1).then(|| ArtistRef {
        provider: "youtube-music".into(),
        id: ids[0].clone(),
    })
}

/// Resolve an official channel through YouTube Music's own artist header.
/// Errors are not cached, so transient failures remain retryable.
pub(crate) async fn youtube_music_from_channel(channel: &str) -> Option<ArtistRef> {
    if !crate::youtube_music::catalog::valid_artist_id(channel) {
        return None;
    }
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, ArtistRef>>,
    > = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    if let Some(found) = cache.lock().ok()?.get(channel).cloned() {
        return Some(found);
    }
    static LIMIT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let _permit = LIMIT.acquire().await.ok()?;
    if let Some(found) = cache.lock().ok()?.get(channel).cloned() {
        return Some(found);
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(7))
        .connect_timeout(Duration::from_secs(3))
        .user_agent("Mozilla/5.0 Burrata/0.1")
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()?;
    let response = client.post("https://music.youtube.com/youtubei/v1/browse")
        .json(&serde_json::json!({"context":{"client":{"clientName":"WEB_REMIX","clientVersion":"1.20250101.01.00","hl":"en","gl":"US"}},"browseId":channel}))
        .send().await.ok()?.error_for_status().ok()?;
    if response.content_length().is_some_and(|n| n > 4_000_000) {
        return None;
    }
    let bytes = response.bytes().await.ok()?;
    if bytes.len() > 4_000_000 {
        return None;
    }
    let found = youtube_music_header_identity(&serde_json::from_slice(&bytes).ok()?, channel)?;
    if let Ok(mut entries) = cache.lock() {
        if entries.len() >= 256 {
            entries.clear();
        }
        entries.insert(channel.to_owned(), found.clone());
    }
    Some(found)
}

#[cfg(test)]
mod youtube_header_tests {
    use super::*;
    use base64::Engine as _;
    fn body(channel: &str, artist: &str) -> serde_json::Value {
        let mut data = vec![0x1a, 24];
        data.extend_from_slice(artist.as_bytes());
        let encoded = base64::engine::general_purpose::URL_SAFE.encode(data);
        serde_json::json!({"header":{"musicImmersiveHeaderRenderer":{
            "subscriptionButton":{"subscribeButtonRenderer":{"channelId":channel}},
            "menu":{"menuRenderer":{"items":[{"menuNavigationItemRenderer":{"navigationEndpoint":{"shareEntityEndpoint":{"serializedShareEntity":encoded}}}}]}}
        }}})
    }
    #[test]
    fn header_share_must_be_typed_and_belong_to_requested_channel() {
        let channel = "UC-XWcJGMTGq9Id_qGeSHA9A";
        let artist = "UC80iwcArxltADbfXSS9oGCQ";
        let fixture = body(channel, artist);
        assert_eq!(
            youtube_music_header_identity(&fixture, channel).unwrap().id,
            artist
        );
        assert!(youtube_music_header_identity(&fixture, "UCOmHUn--16B90oW2L6FRR3A").is_none());
        assert!(youtube_music_header_identity(&body(channel, "not-a-channel"), channel).is_none());
    }
}
