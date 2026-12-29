//! Reverse artist lookup using explicit MusicBrainz URL relationships.
//! Names only find candidates; they never establish identity.
use crate::artists::{ArtistCredentials, ArtistRef, ArtistService};
use futures_util::{stream, StreamExt};
use std::{future::Future, time::Duration};
use url::Url;

const CROSSWALK_CACHE: &str = "artists.catalog-identity.provider-mbid.v1";
const CROSSWALK_CACHE_TTL_SECONDS: u64 = 30 * 24 * 60 * 60;
const UNLINKED_URL_CACHE: &str = "artists.catalog-identity.unlinked-url.v1";
const UNLINKED_URL_CACHE_TTL_SECONDS: u64 = 24 * 60 * 60;
// Generic name-search misses from older builds cannot suppress the alias-aware lookup.
const UNLINKED_YOUTUBE_MUSIC_URL_CACHE: &str =
    "artists.catalog-identity.youtube-music-unlinked-url.v2";
const FALLBACK_CANDIDATE_LIMIT: usize = 8;

fn canonical_provider_id(artist: &ArtistRef) -> Option<String> {
    if artist.id.is_empty() || artist.id.len() > 2048 {
        return None;
    }
    match artist.provider.as_str() {
        "bandcamp" => crate::bandcamp_artist_http::native_artist_origin(&artist.id)
            .map(|origin| origin.origin().ascii_serialization()),
        "spotify" | "youtube-music" | "monochrome" | "discogs" => Some(artist.id.clone()),
        _ => None,
    }
}

fn allowed_relation_types(provider: &str, resource: &str) -> &'static [&'static str] {
    match provider {
        "youtube-music"
            if resource
                .strip_prefix("https://music.youtube.com/channel/")
                .is_some_and(crate::youtube_music::catalog::valid_artist_id) =>
        {
            &["free streaming", "streaming", "youtube", "youtube music"]
        }
        "spotify" | "youtube-music" | "youtube" => &["free streaming", "streaming", "youtube"],
        "bandcamp" => &["bandcamp"],
        "discogs" => &["discogs"],
        "monochrome" => &["free streaming", "streaming"],
        _ => &[],
    }
}

fn resource_url_variants(provider: &str, canonical_id: &str) -> Vec<String> {
    match provider {
        "spotify" => vec![format!("https://open.spotify.com/artist/{canonical_id}")],
        "youtube-music" => vec![
            format!("https://music.youtube.com/channel/{canonical_id}"),
            format!("https://www.youtube.com/channel/{canonical_id}"),
        ],
        "bandcamp" => vec![canonical_id.to_owned(), format!("{canonical_id}/")],
        "discogs" => vec![format!("https://www.discogs.com/artist/{canonical_id}")],
        "monochrome" => vec![
            format!("https://tracks.monochrome.st/artists/{canonical_id}"),
            format!("https://monochrome.tf/artists/{canonical_id}"),
        ],
        _ => vec![],
    }
}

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
            matches!(
                url.host_str(),
                Some("music.youtube.com" | "www.youtube.com" | "youtube.com")
            ) && path.strip_prefix("/channel/") == Some(artist.id.as_str())
        }
        "bandcamp" => {
            crate::bandcamp_artist_http::native_artist_origin(&artist.id).is_some_and(|expected| {
                crate::bandcamp_artist_http::native_artist_origin(value) == Some(expected)
            })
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
pub fn cached_musicbrainz(store: &crate::storage::Store, artist: &ArtistRef) -> Option<ArtistRef> {
    cached_musicbrainz_relation(store, artist).map(|(musicbrainz, _)| musicbrainz)
}

pub fn cached_musicbrainz_relation(
    store: &crate::storage::Store,
    artist: &ArtistRef,
) -> Option<(ArtistRef, String)> {
    let canonical_id = canonical_provider_id(artist)?;
    let key = format!("{}:{canonical_id}", artist.provider);
    let cached = store.get_provider_cache(CROSSWALK_CACHE, &key).ok()??;
    let id = cached["musicbrainzArtistId"].as_str()?;
    let source_url = cached["sourceUrl"].as_str()?;
    if cached["version"] != 1
        || cached["provider"].as_str() != Some(artist.provider.as_str())
        || cached["providerArtistId"].as_str() != Some(canonical_id.as_str())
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
pub fn cache_verified_musicbrainz(
    store: &crate::storage::Store,
    artist: &ArtistRef,
    musicbrainz_id: &str,
    source_url: &str,
) {
    cache_verified_musicbrainz_with_evidence(store, artist, musicbrainz_id, source_url, None);
}

fn cache_verified_musicbrainz_with_evidence(
    store: &crate::storage::Store,
    artist: &ArtistRef,
    musicbrainz_id: &str,
    source_url: &str,
    relation_type: Option<&str>,
) {
    let Some(canonical_id) = canonical_provider_id(artist) else {
        return;
    };
    if !crate::spotify_mb_crosswalk::valid_mbid(musicbrainz_id)
        || !matches_artist_link(artist, source_url)
    {
        return;
    }
    let key = format!("{}:{canonical_id}", artist.provider);
    let mut payload = serde_json::json!({
        "version": 1,
        "provider": artist.provider,
        "providerArtistId": canonical_id,
        "musicbrainzArtistId": musicbrainz_id,
        "sourceUrl": source_url,
    });
    if let Some(rel_type) = relation_type {
        payload["relationType"] = serde_json::json!(rel_type);
        payload["evidence"] =
            serde_json::json!(format!("Linked via MusicBrainz URL relation ({rel_type})"));
    }
    let _ = store.set_provider_cache(CROSSWALK_CACHE, &key, &payload, CROSSWALK_CACHE_TTL_SECONDS);
}

pub fn verified_relation_url(artist: &ArtistRef, links: &[String]) -> Option<String> {
    let matches = links
        .iter()
        .filter(|link| matches_artist_link(artist, link.as_str()))
        .collect::<Vec<_>>();
    (matches.len() == 1).then(|| matches[0].clone())
}

enum FallbackLookupOutcome {
    Linked(ArtistRef, String),
    ExhaustedEmpty,
    RetryableOrAmbiguous,
}

/// Returns an unambiguous MusicBrainz artist only when its own URL relations
/// identify `artist`. Order: `/ws/2/url?resource=...&inc=artist-rels` (with
/// restricted relation types) -> link-verified name-search fallback (including
/// `expand_youtube_links` for YouTube Music) -> none (24 h negative cache only
/// when `/ws/2/url` returned 404 and the fallback cleanly found nothing).
/// A URL response rejected by the relation verifier ends the lookup.
pub async fn lookup(service: &ArtistService, artist: &ArtistRef, name: &str) -> Vec<ArtistRef> {
    lookup_with_youtube_expander(service, artist, name, |links| async move {
        expand_youtube_links(&links).await
    })
    .await
}

pub async fn lookup_with_youtube_expander<F, Fut>(
    service: &ArtistService,
    artist: &ArtistRef,
    name: &str,
    expand_youtube: F,
) -> Vec<ArtistRef>
where
    F: Fn(Vec<String>) -> Fut + Copy,
    Fut: Future<Output = Vec<String>> + Send,
{
    let Some(canonical_id) = canonical_provider_id(artist) else {
        return vec![];
    };
    if let Some(cached) = cached_musicbrainz(service.store(), artist) {
        return vec![cached];
    }
    let cache_key = format!("{}:{canonical_id}", artist.provider);
    let unlinked_cache = if artist.provider == "youtube-music" {
        UNLINKED_YOUTUBE_MUSIC_URL_CACHE
    } else {
        UNLINKED_URL_CACHE
    };
    if service
        .store()
        .get_provider_cache(unlinked_cache, &cache_key)
        .ok()
        .flatten()
        .is_some()
    {
        return vec![];
    }

    let mut all_not_found = true;
    for resource in resource_url_variants(&artist.provider, &canonical_id) {
        match service.musicbrainz_url_artist_rels(&resource).await {
            Ok(Some(body)) => {
                all_not_found = false;
                let Some(matches) = crate::artist_alias_discovery::url_artist_relation_matches(
                    &body,
                    &resource,
                    Some(allowed_relation_types(&artist.provider, &resource)),
                ) else {
                    return vec![];
                };
                let mut distinct = std::collections::BTreeMap::<String, Option<String>>::new();
                for (mbid, rel_type) in matches {
                    distinct.entry(mbid).or_insert(rel_type);
                }
                if distinct.len() == 1 {
                    let (mbid, rel_type) = distinct.into_iter().next().expect("one artist");
                    cache_verified_musicbrainz_with_evidence(
                        service.store(),
                        artist,
                        &mbid,
                        &resource,
                        rel_type.as_deref(),
                    );
                    return vec![ArtistRef {
                        provider: "musicbrainz".into(),
                        id: mbid,
                    }];
                }
                if distinct.len() > 1 {
                    return vec![];
                }
            }
            Ok(None) => continue,
            Err(_) => return vec![],
        }
    }

    match lookup_by_name_fallback_with_expander(service, artist, name, expand_youtube).await {
        FallbackLookupOutcome::Linked(candidate, relation_url) => {
            cache_verified_musicbrainz(service.store(), artist, &candidate.id, &relation_url);
            vec![candidate]
        }
        FallbackLookupOutcome::ExhaustedEmpty => {
            if all_not_found {
                let _ = service.store().set_provider_cache(
                    unlinked_cache,
                    &cache_key,
                    &serde_json::json!({ "unlinked": true }),
                    UNLINKED_URL_CACHE_TTL_SECONDS,
                );
            }
            vec![]
        }
        FallbackLookupOutcome::RetryableOrAmbiguous => vec![],
    }
}

async fn lookup_by_name_fallback_with_expander<F, Fut>(
    service: &ArtistService,
    artist: &ArtistRef,
    name: &str,
    expand_youtube: F,
) -> FallbackLookupOutcome
where
    F: Fn(Vec<String>) -> Fut + Copy,
    Fut: Future<Output = Vec<String>> + Send,
{
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 120 {
        return FallbackLookupOutcome::RetryableOrAmbiguous;
    }
    let search = async {
        if artist.provider == "youtube-music" {
            let (rows, complete) = service.navigation_musicbrainz_name_search(name).await?;
            return Ok::<_, String>((rows, complete));
        }
        let page = service
            .search_artists_for_match(
                "musicbrainz",
                name,
                1,
                FALLBACK_CANDIDATE_LIMIT as u32,
                &ArtistCredentials::default(),
            )
            .await?;
        Ok((page.results, true))
    };
    let Ok(Ok((rows, complete))) = tokio::time::timeout(Duration::from_secs(4), search).await
    else {
        return FallbackLookupOutcome::RetryableOrAmbiguous;
    };
    // The shared alias query can return a broader roster. A partial YTM roster cannot prove
    // uniqueness, and each candidate still needs an exact provider identity relationship.
    if !complete || rows.len() > FALLBACK_CANDIDATE_LIMIT {
        return FallbackLookupOutcome::RetryableOrAmbiguous;
    }
    let checks = stream::iter(rows.into_iter().map(|row| async move {
        let candidate = row.artist;
        let links = service.catalog_artist_identity_links(&candidate).await?;
        let direct = links
            .iter()
            .find(|link| matches_artist_link(artist, link))
            .cloned();
        let matched_url = if let Some(url) = direct {
            Some(url)
        } else if artist.provider == "youtube-music" {
            let expanded = expand_youtube(links).await;
            expanded
                .iter()
                .find(|link| matches_artist_link(artist, link))
                .cloned()
        } else {
            None
        };
        Ok::<_, String>(matched_url.map(|url| (candidate, url)))
    }))
    .buffer_unordered(4)
    .collect::<Vec<_>>();
    // Do not accept a partial result: another candidate might prove ambiguity.
    let Ok(matches) = tokio::time::timeout(Duration::from_secs(12), checks).await else {
        return FallbackLookupOutcome::RetryableOrAmbiguous;
    };
    let Ok(matches) = matches.into_iter().collect::<Result<Vec<_>, _>>() else {
        return FallbackLookupOutcome::RetryableOrAmbiguous;
    };
    let mut distinct = std::collections::BTreeMap::<String, (ArtistRef, String)>::new();
    for (candidate, url) in matches.into_iter().flatten() {
        distinct
            .entry(candidate.id.clone())
            .or_insert((candidate, url));
    }
    match distinct.len() {
        0 => FallbackLookupOutcome::ExhaustedEmpty,
        1 => {
            let (_, (candidate, url)) = distinct.into_iter().next().expect("one candidate");
            FallbackLookupOutcome::Linked(candidate, url)
        }
        _ => FallbackLookupOutcome::RetryableOrAmbiguous,
    }
}

/// Typed, browseable provider identities from exact MusicBrainz relations.
pub fn linked_artist_refs(links: &[String]) -> Vec<ArtistRef> {
    let mut refs = Vec::new();
    for value in links {
        if let Some(origin) = crate::bandcamp_artist_http::native_artist_origin(value) {
            let artist = ArtistRef {
                provider: "bandcamp".into(),
                id: origin.origin().ascii_serialization(),
            };
            if !refs.contains(&artist) {
                refs.push(artist);
            }
            continue;
        }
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

fn extract_youtube_channel_id_from_html(body: &str) -> Option<String> {
    const NEEDLES: &[&str] = &[
        "https://www.youtube.com/channel/",
        r#""externalId":""#,
        r#""channelId":""#,
    ];
    for needle in NEEDLES {
        let Some(start) = body.find(needle) else {
            continue;
        };
        let rest = &body[start + needle.len()..];
        let candidate: String = rest.chars().take(24).collect();
        if crate::youtube_music::catalog::valid_artist_id(&candidate) {
            return Some(candidate);
        }
    }
    None
}

async fn resolve_youtube_handle_or_user_channel(url: &str) -> Option<String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .connect_timeout(Duration::from_secs(3))
        .user_agent("Mozilla/5.0 Burrata/0.1")
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()?;
    let response = client.get(url).send().await.ok()?.error_for_status().ok()?;
    if response.content_length().is_some_and(|n| n > 2_000_000) {
        return None;
    }
    let bytes = response.bytes().await.ok()?;
    if bytes.len() > 2_000_000 {
        return None;
    }
    extract_youtube_channel_id_from_html(&String::from_utf8_lossy(&bytes))
}

/// Expand only explicit, typed MusicBrainz YouTube channel, @handle, or /user/
/// relations through the provider's own artist header. Other URLs and names are never probes.
pub async fn expand_youtube_links(links: &[String]) -> Vec<String> {
    let mut channels = std::collections::BTreeSet::new();
    let mut handle_urls = std::collections::BTreeSet::new();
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
        let path = url.path().trim_end_matches('/');
        if let Some(id) = path.strip_prefix("/channel/") {
            if crate::youtube_music::catalog::valid_artist_id(id) {
                channels.insert(id.to_owned());
            }
            continue;
        }
        if matches!(url.host_str(), Some("youtube.com" | "www.youtube.com")) {
            let parts: Vec<_> = path.split('/').collect();
            match parts.as_slice() {
                ["", handle]
                    if handle.starts_with('@')
                        && handle.len() > 1
                        && handle.len() <= 101
                        && handle.bytes().skip(1).all(|b| {
                            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
                        }) =>
                {
                    handle_urls.insert(format!("https://www.youtube.com/{handle}"));
                }
                ["", "user", user]
                    if !user.is_empty()
                        && user.len() <= 100
                        && user.bytes().all(|b| {
                            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
                        }) =>
                {
                    handle_urls.insert(format!("https://www.youtube.com/user/{user}"));
                }
                _ => {}
            }
        }
    }
    let resolved_handles = stream::iter(
        handle_urls
            .into_iter()
            .map(|url| async move { resolve_youtube_handle_or_user_channel(&url).await }),
    )
    .buffer_unordered(2)
    .collect::<Vec<_>>();
    for channel in tokio::time::timeout(Duration::from_millis(2500), resolved_handles)
        .await
        .unwrap_or_default()
        .into_iter()
        .flatten()
    {
        channels.insert(channel);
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
    fn reverse_lookup_accepts_youtube_music_type_only_for_native_channel_urls() {
        let native = "https://music.youtube.com/channel/UCfWELfxrSN1ryuNWZtXqR3g";
        let general = "https://www.youtube.com/channel/UCfWELfxrSN1ryuNWZtXqR3g";
        let mbid = "a7f7df4a-77d8-4f12-8acd-5c60c93f4de8";
        let matches = |resource| {
            crate::artist_alias_discovery::url_artist_relation_matches(
                &serde_json::json!({
                    "resource": resource,
                    "relations": [{
                        "type": "youtube music",
                        "target-type": "artist",
                        "artist": {"id": mbid},
                    }],
                }),
                resource,
                Some(allowed_relation_types("youtube-music", resource)),
            )
            .unwrap()
        };
        assert_eq!(
            matches(native),
            vec![(mbid.into(), Some("youtube music".into()))]
        );
        assert!(matches(general).is_empty());
    }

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
    fn bandcamp_native_origins_are_canonical_and_unverified_profiles_are_rejected() {
        let links = [
            "https://artist.bandcamp.com/",
            "https://label.bandcamp.com/music",
            "https://artist.bandcamp.com/album/single",
            "https://daily.bandcamp.com/",
            "https://soundcloud.com/artist",
            "https://soundcloud.com/search",
            "https://www.youtube.com/channel/UC-XWcJGMTGq9Id_qGeSHA9A",
            "https://youtube.com/@uploader",
            "https://tidal.com/artist/123",
            "https://artist.bandcamp.com.evil.test/",
            "https://user@soundcloud.com/artist",
        ]
        .map(str::to_owned);
        assert_eq!(
            linked_artist_refs(&links),
            vec![
                ArtistRef {
                    provider: "bandcamp".into(),
                    id: "https://artist.bandcamp.com".into(),
                },
                ArtistRef {
                    provider: "bandcamp".into(),
                    id: "https://label.bandcamp.com".into(),
                },
            ]
        );
        let mono = ArtistRef {
            provider: "monochrome".into(),
            id: "123".into(),
        };
        assert!(!matches_artist_link(&mono, "https://tidal.com/artist/123"));
        let bandcamp = ArtistRef {
            provider: "bandcamp".into(),
            id: "https://artist.bandcamp.com".into(),
        };
        assert!(matches_artist_link(
            &bandcamp,
            "https://Artist.bandcamp.com/music"
        ));
        assert!(!matches_artist_link(
            &bandcamp,
            "https://artist.bandcamp.com/album/single"
        ));
    }

    #[test]
    fn provider_mbid_cache_is_bound_to_exact_provider_identity_and_url_proof() {
        let store = crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap();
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
        let store = crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap();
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

    async fn spawn_mock_mb_url_server(
        responses: std::collections::VecDeque<(u16, serde_json::Value)>,
    ) -> (
        String,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        tokio::task::JoinHandle<()>,
    ) {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc, Mutex,
        };
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let queue = Arc::new(Mutex::new(responses));
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = hits.clone();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let _ = socket.read(&mut buf).await;
                hits_clone.fetch_add(1, Ordering::SeqCst);
                let next = queue.lock().unwrap().pop_front();
                let (status, body) = match next {
                    Some((code, json)) => (code, json.to_string()),
                    None => (500, r#"{"error":"unexpected extra request"}"#.to_owned()),
                };
                let reason = match status {
                    200 => "OK",
                    404 => "Not Found",
                    503 => "Service Unavailable",
                    _ => "Error",
                };
                let reply = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        (format!("http://{addr}/ws/2"), hits, handle)
    }

    #[tokio::test]
    async fn cold_youtube_music_alias_nomination_requires_a_complete_unique_exact_link() {
        use serde_json::json;
        use std::sync::{atomic::Ordering, Arc};

        let artist = ArtistRef {
            provider: "youtube-music".into(),
            id: "UC1234567890123456789012".into(),
        };
        let name = "नीला आसमान समूह";
        let mbid = "00000000-0000-4000-8000-000000000011";
        let other_mbid = "00000000-0000-4000-8000-000000000012";
        let exact_link = format!("https://music.youtube.com/channel/{}", artist.id);
        let wrong_link = "https://music.youtube.com/channel/UC9876543210987654321098";
        let row = json!({
            "id": mbid, "name":"Neela Aasman Group",
            "aliases":[{"name":name,"locale":"hi","primary":true,"type":"Artist name"}],
        });
        let other_row = json!({"id":other_mbid,"name":"Another Artist"});
        for (count, rows, links, should_link, should_cache_miss) in [
            (1, vec![row.clone()], vec![exact_link.as_str()], true, false),
            (2, vec![row.clone()], vec![], false, false),
            (
                2,
                vec![row.clone(), other_row],
                vec![exact_link.as_str(), exact_link.as_str()],
                false,
                false,
            ),
            (1, vec![row], vec![wrong_link], false, true),
        ] {
            let mut responses = std::collections::VecDeque::from([
                (404, json!({})),
                (404, json!({})),
                (200, json!({"count":count,"artists":rows})),
            ]);
            // Each candidate gets its exact artist response. Seed the second in-cache so
            // the order of concurrent evidence requests cannot affect the ambiguity case.
            if let Some(first) = links.first() {
                responses.push_back((
                    200,
                    json!({
                        "id":mbid,"relations":[{"url":{"resource":first}}],
                    }),
                ));
            }
            let (endpoint, hits, server) = spawn_mock_mb_url_server(responses).await;
            let store = Arc::new(
                crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap(),
            );
            let cache_key = format!("youtube-music:{}", artist.id);
            store
                .set_provider_cache(
                    UNLINKED_URL_CACHE,
                    &cache_key,
                    &json!({"unlinked":true}),
                    3600,
                )
                .unwrap();
            store
                .set_provider_cache(
                    "artists.search.musicbrainz",
                    &format!("{name}:1:8"),
                    &json!({"count":0,"artists":[]}),
                    3600,
                )
                .unwrap();
            if let Some(second) = links.get(1) {
                store
                    .set_provider_cache(
                        "artists.profile.musicbrainz",
                        other_mbid,
                        &json!({"id":other_mbid,"relations":[{"url":{"resource":second}}]}),
                        3600,
                    )
                    .unwrap();
            }
            let mut service = ArtistService::new(store.clone()).unwrap();
            service.set_musicbrainz_endpoint_for_test(endpoint);
            let no_expansion = |_| async { Vec::new() };
            let actual = lookup_with_youtube_expander(&service, &artist, name, no_expansion).await;
            assert_eq!(
                actual,
                should_link
                    .then(|| ArtistRef {
                        provider: "musicbrainz".into(),
                        id: mbid.into(),
                    })
                    .into_iter()
                    .collect::<Vec<_>>(),
            );
            let expected_hits = if links.is_empty() { 3 } else { 4 };
            assert_eq!(hits.load(Ordering::SeqCst), expected_hits);
            assert_eq!(
                store
                    .get_provider_cache(UNLINKED_YOUTUBE_MUSIC_URL_CACHE, &cache_key)
                    .unwrap()
                    .is_some(),
                should_cache_miss,
            );
            if should_link || should_cache_miss {
                assert_eq!(
                    lookup_with_youtube_expander(&service, &artist, name, no_expansion).await,
                    actual,
                );
                assert_eq!(hits.load(Ordering::SeqCst), expected_hits);
            }
            server.abort();
        }
    }

    #[tokio::test]
    async fn url_reverse_lookup_handles_exact_differing_name_relation_types_ambiguity_404_and_503()
    {
        use std::sync::atomic::Ordering;
        let mbid_a = "00000000-0000-4000-8000-0000000000a1";
        let mbid_b = "00000000-0000-4000-8000-0000000000b2";
        let spotify_url = "https://open.spotify.com/artist/1111111111111111111111";
        let ignored_url = "https://open.spotify.com/artist/2222222222222222222222";
        let multi_url = "https://open.spotify.com/artist/3333333333333333333333";
        let retry_url = "https://open.spotify.com/artist/5555555555555555555555";
        let bandcamp_origin = "https://soloband.bandcamp.com";
        let yt_channel = "https://www.youtube.com/channel/UC1234567890123456789012";

        let queue = std::collections::VecDeque::from([
            // 1. Valid Spotify URL relation with differing MB artist name -> linked & cached
            (
                200,
                serde_json::json!({
                    "resource": spotify_url,
                    "relations": [{
                        "type": "free streaming",
                        "target-type": "artist",
                        "artist": { "id": mbid_a, "name": "Different Script Artist Name" }
                    }]
                }),
            ),
            // 2. Ignored relation type -> falls back to link-verified name search (empty)
            (
                200,
                serde_json::json!({
                    "resource": ignored_url,
                    "relations": [{
                        "type": "official homepage",
                        "target-type": "artist",
                        "artist": { "id": mbid_a, "name": "Some Artist" }
                    }]
                }),
            ),
            (200, serde_json::json!({"artists": []})),
            // 3. Multi-MBID ambiguous -> empty
            (
                200,
                serde_json::json!({
                    "resource": multi_url,
                    "relations": [
                        { "type": "free streaming", "target-type": "artist", "artist": { "id": mbid_a, "name": "Artist One" } },
                        { "type": "streaming", "target-type": "artist", "artist": { "id": mbid_b, "name": "Artist Two" } }
                    ]
                }),
            ),
            // 4. 404 + empty fallback -> unlinked negative-cached 24h (next call skips HTTP)
            (404, serde_json::json!({"error": "Not Found"})),
            (200, serde_json::json!({"artists": []})),
            // 5. 503 x3 on /ws/2/url -> uncached retryable, then 200 succeeds
            (503, serde_json::json!({"error": "Busy"})),
            (503, serde_json::json!({"error": "Busy"})),
            (503, serde_json::json!({"error": "Busy"})),
            (
                200,
                serde_json::json!({
                    "resource": retry_url,
                    "relations": [{ "type": "streaming", "target-type": "artist", "artist": { "id": mbid_b, "name": "Recovered Artist" } }]
                }),
            ),
            // 6. Bandcamp 404 on bare origin -> succeeds on trailing-slash variant with "bandcamp" rel
            (404, serde_json::json!({"error": "Not Found"})),
            (
                200,
                serde_json::json!({
                    "resource": format!("{bandcamp_origin}/"),
                    "relations": [{ "type": "bandcamp", "target-type": "artist", "artist": { "id": mbid_a, "name": "Solo Band" } }]
                }),
            ),
            // 7. YTM 404 on music.youtube.com -> succeeds on www.youtube.com/channel/... with "youtube" rel
            (404, serde_json::json!({"error": "Not Found"})),
            (
                200,
                serde_json::json!({
                    "resource": yt_channel,
                    "relations": [{ "type": "youtube", "target-type": "artist", "artist": { "id": mbid_b, "name": "YT Artist" } }]
                }),
            ),
            // 8. YTM /ws/2/url 404 x2 -> fallback artist search -> artist url-rels has @handle -> expanded -> linked
            (404, serde_json::json!({"error": "Not Found"})),
            (404, serde_json::json!({"error": "Not Found"})),
            (
                200,
                serde_json::json!({"count":1,"artists": [{ "id": mbid_a, "name": "Handle Artist" }]}),
            ),
            (
                200,
                serde_json::json!({
                    "id": mbid_a,
                    "relations": [{ "url": { "resource": "https://www.youtube.com/@HandleArtist" } }]
                }),
            ),
            // 9. /ws/2/url 404 + fallback 503 -> does NOT write 24h negative cache; next retry hits HTTP again
            (404, serde_json::json!({"error": "Not Found"})),
            (503, serde_json::json!({"error": "Busy"})),
            (503, serde_json::json!({"error": "Busy"})),
            (503, serde_json::json!({"error": "Busy"})),
            (
                200,
                serde_json::json!({
                    "resource": "https://open.spotify.com/artist/6666666666666666666666",
                    "relations": [{ "type": "free streaming", "target-type": "artist", "artist": { "id": mbid_b, "name": "Fallback Retry" } }]
                }),
            ),
        ]);

        let (endpoint, hits, server) = spawn_mock_mb_url_server(queue).await;
        let store = std::sync::Arc::new(
            crate::test_support::open_store(std::path::Path::new(":memory:")).unwrap(),
        );
        let mut service = ArtistService::new(store.clone()).unwrap();
        service.set_musicbrainz_endpoint_for_test(endpoint);

        // 1. Differing name + warm 0-request cache check
        let spotify = ArtistRef {
            provider: "spotify".into(),
            id: "1111111111111111111111".into(),
        };
        assert_eq!(
            lookup(&service, &spotify, "Completely Different Display Name").await,
            vec![ArtistRef {
                provider: "musicbrainz".into(),
                id: mbid_a.into()
            }]
        );
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(
            lookup(&service, &spotify, "Completely Different Display Name").await,
            vec![ArtistRef {
                provider: "musicbrainz".into(),
                id: mbid_a.into()
            }]
        );
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // 2. Ignored relation type
        let ignored = ArtistRef {
            provider: "spotify".into(),
            id: "2222222222222222222222".into(),
        };
        assert!(lookup(&service, &ignored, "Some Artist").await.is_empty());

        // 3. Multi-MBID ambiguous
        let multi = ArtistRef {
            provider: "spotify".into(),
            id: "3333333333333333333333".into(),
        };
        assert!(lookup(&service, &multi, "Ambiguous").await.is_empty());

        // 4. 404 + empty fallback -> negative cached (2 requests, then 0 on repeat)
        let missing = ArtistRef {
            provider: "spotify".into(),
            id: "4444444444444444444444".into(),
        };
        let hits_before_404 = hits.load(Ordering::SeqCst);
        assert!(lookup(&service, &missing, "Missing").await.is_empty());
        assert_eq!(hits.load(Ordering::SeqCst), hits_before_404 + 2);
        assert!(lookup(&service, &missing, "Missing").await.is_empty());
        assert_eq!(hits.load(Ordering::SeqCst), hits_before_404 + 2);

        // 5. 503 uncached retryable, followed by 200 success
        let retry = ArtistRef {
            provider: "spotify".into(),
            id: "5555555555555555555555".into(),
        };
        assert!(lookup(&service, &retry, "Retry").await.is_empty());
        assert_eq!(
            lookup(&service, &retry, "Retry").await,
            vec![ArtistRef {
                provider: "musicbrainz".into(),
                id: mbid_b.into()
            }]
        );

        // 6. Bandcamp canonical origin + trailing slash variant
        let bandcamp = ArtistRef {
            provider: "bandcamp".into(),
            id: bandcamp_origin.into(),
        };
        assert_eq!(
            lookup(&service, &bandcamp, "Solo Band").await,
            vec![ArtistRef {
                provider: "musicbrainz".into(),
                id: mbid_a.into()
            }]
        );

        // 7. YTM fallback to www.youtube.com/channel/<id>
        let ytm = ArtistRef {
            provider: "youtube-music".into(),
            id: "UC1234567890123456789012".into(),
        };
        assert_eq!(
            lookup(&service, &ytm, "YT Artist").await,
            vec![ArtistRef {
                provider: "musicbrainz".into(),
                id: mbid_b.into()
            }]
        );

        // 8. YTM link-verified name fallback expands https://www.youtube.com/@HandleArtist to the YTM channel
        let ytm_handle = ArtistRef {
            provider: "youtube-music".into(),
            id: "UC9876543210987654321098".into(),
        };
        let resolved_via_handle =
            lookup_with_youtube_expander(&service, &ytm_handle, "Handle Artist", |links| {
                let expanded = links
                    .iter()
                    .any(|link| link == "https://www.youtube.com/@HandleArtist")
                    .then(|| {
                        "https://music.youtube.com/channel/UC9876543210987654321098".to_owned()
                    })
                    .into_iter()
                    .collect();
                async move { expanded }
            })
            .await;
        assert_eq!(
            resolved_via_handle,
            vec![ArtistRef {
                provider: "musicbrainz".into(),
                id: mbid_a.into()
            }]
        );
        let hits_after_handle = hits.load(Ordering::SeqCst);
        assert_eq!(
            lookup(&service, &ytm_handle, "Handle Artist").await,
            vec![ArtistRef {
                provider: "musicbrainz".into(),
                id: mbid_a.into()
            }]
        );
        assert_eq!(hits.load(Ordering::SeqCst), hits_after_handle);

        // 9. /ws/2/url 404 + fallback 503 does not negative-cache
        let fallback_retry = ArtistRef {
            provider: "spotify".into(),
            id: "6666666666666666666666".into(),
        };
        assert!(lookup(&service, &fallback_retry, "Fallback Retry")
            .await
            .is_empty());
        assert_eq!(
            lookup(&service, &fallback_retry, "Fallback Retry").await,
            vec![ArtistRef {
                provider: "musicbrainz".into(),
                id: mbid_b.into()
            }]
        );

        assert_eq!(
            extract_youtube_channel_id_from_html(
                r#"<html><link rel="canonical" href="https://www.youtube.com/channel/UC9876543210987654321098"></html>"#
            ).as_deref(),
            Some("UC9876543210987654321098")
        );

        server.abort();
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
pub async fn youtube_music_from_channel(channel: &str) -> Option<ArtistRef> {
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
