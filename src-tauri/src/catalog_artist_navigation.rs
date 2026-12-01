//! Navigation-only artist suggestions, incremental Tier 2 linking, and preview evaluation.
use crate::{
    artists::{ArtistCredentials, ArtistRef, ArtistReleaseRef, ArtistSearchResult},
    catalog_artist_corroboration::{
        self as corroboration, ArtistLinkingSettings, Candidate, CandidatePreview,
        CatalogEvidence, Proof, RecordingEvidence, ReleaseEvidence, Resolution,
    },
    catalog_artist_crosswalk,
    discovery::DiscoveryRequest,
    models::Track,
    storage::artist_links::AutoArtistLinkRecord,
    AppState,
};
use futures_util::{stream, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::BTreeMap, time::Duration};

const DAY: u64 = 24 * 60 * 60;
const REVERIFY_INTERVAL_SECONDS: u64 = 7 * DAY;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const EVIDENCE_CONCURRENCY: usize = 4;
const MATCH_CACHE: &str = "artists.navigation.corroboration.v2";
const EVIDENCE_CACHE: &str = "artists.navigation.corroboration-evidence.v2";

const PROVIDERS: &[&str] = &[
    "musicbrainz",
    "youtube-music",
    "spotify",
    "bandcamp",
    "discogs",
    "monochrome",
];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Suggestion {
    #[serde(flatten)]
    row: ArtistSearchResult,
    verified_links: Vec<ArtistRef>,
}

#[derive(Serialize, Deserialize)]
struct CachedEvidence {
    is_label: bool,
    catalog: CatalogEvidence,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Seed {
    pub artist: ArtistRef,
    pub name: String,
    pub aliases: Vec<String>,
    pub catalog: CatalogEvidence,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ArtistLinkPreview {
    pub anchor: ArtistRef,
    pub name: String,
    pub providers: BTreeMap<String, Vec<CandidatePreview>>,
}

fn provider_identity(provider: &str, id: &str) -> bool {
    PROVIDERS.contains(&provider) && !id.is_empty() && id.len() <= 512
}

fn search_row(
    provider: &str,
    id: String,
    name: String,
    url: String,
    image_url: Option<String>,
    label: bool,
) -> ArtistSearchResult {
    ArtistSearchResult {
        artist: ArtistRef {
            provider: provider.into(),
            id,
        },
        name,
        source_url: url,
        image_url,
        artist_type: label.then(|| "Label".into()),
        sort_name: None,
        disambiguation: None,
        country: None,
        begin_date: None,
        end_date: None,
        score: None,
    }
}

async fn bounded<T>(
    label: &str,
    fut: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::time::timeout(REQUEST_TIMEOUT, fut)
        .await
        .map_err(|_| format!("{label} timed out after {}s", REQUEST_TIMEOUT.as_secs()))?
}

async fn candidates(
    state: &AppState,
    provider: &str,
    query: &str,
) -> Result<Vec<ArtistSearchResult>, String> {
    if !PROVIDERS.contains(&provider) || query.trim().is_empty() || query.chars().count() > 120 {
        return Err("Invalid artist navigation search".into());
    }
    match provider {
        "spotify" => Ok(bounded(
            "Spotify artist search",
            state.remote_playlists.navigation_artist_search(query),
        )
        .await?
        .into_iter()
        .map(|row| search_row(provider, row.id, row.name, row.url, row.artwork_url, false))
        .collect()),
        "bandcamp" => {
            let page = bounded(
                "Bandcamp artist search",
                state.discovery.search_source(
                    DiscoveryRequest {
                        query: query.into(),
                        source_ids: vec![provider.into()],
                        kinds: vec!["artist".into()],
                        cursor: None,
                        limit: Some(5),
                        isrc: None,
                        exact_video_url: false,
                    },
                    provider,
                ),
            )
            .await?;
            Ok(page
                .results
                .into_iter()
                .filter_map(|row| {
                    let url = row.url?;
                    let origin = crate::bandcamp_artist_http::native_artist_origin(&url)?;
                    Some(search_row(
                        provider,
                        origin.origin().ascii_serialization(),
                        row.title,
                        url,
                        row.artwork_url,
                        row.data["isLabel"].as_bool().unwrap_or(false),
                    ))
                })
                .take(5)
                .collect())
        }
        _ => {
            let credentials = if provider == "discogs" {
                crate::artist_credentials(state.connections.clone()).await?
            } else {
                ArtistCredentials::default()
            };
            Ok(bounded(
                "Catalog artist search",
                state
                    .artists
                    .search_artists_for(provider, query, 1, 5, &credentials),
            )
            .await?
            .results)
        }
    }
}

pub(crate) async fn suggestions(
    state: &AppState,
    provider: &str,
    query: &str,
) -> Result<Vec<Suggestion>, String> {
    Ok(candidates(state, provider, query)
        .await?
        .into_iter()
        .take(5)
        .filter(|row| row.artist_type.as_deref() != Some("Label"))
        .map(|row| {
            let verified_links =
                catalog_artist_crosswalk::cached_musicbrainz(&state.store, &row.artist)
                    .into_iter()
                    .collect();
            Suggestion {
                row,
                verified_links,
            }
        })
        .collect())
}

fn releases(items: Vec<ArtistReleaseRef>, provider: &str) -> Vec<ReleaseEvidence> {
    items
        .into_iter()
        .filter(|row| row.release.provider == provider)
        .take(100)
        .map(|row| {
            let single = row
                .primary_type
                .as_deref()
                .is_some_and(|kind| kind.eq_ignore_ascii_case("single"));
            ReleaseEvidence {
                title: row.title,
                year: row.year.and_then(|year| year.try_into().ok()),
                track_count: row.track_count,
                single,
            }
        })
        .collect()
}

fn recording(track: Track) -> RecordingEvidence {
    let release_id = track.provenance["releaseId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    RecordingEvidence {
        title: track.title,
        duration_seconds: track.duration_seconds,
        isrc: track.isrc,
        release_id,
    }
}

fn proof_from_auto_record(record: &AutoArtistLinkRecord) -> Proof {
    let titles = record.matched_titles.clone();
    match record.evidence_kind.as_str() {
        "X" => Proof::X { sources: titles },
        "I" | "E1" => Proof::I { isrcs: titles },
        "R1" => Proof::R1 { releases: titles },
        "R2" | "E2" => Proof::R2 { releases: titles },
        "T2" => Proof::T2 { recordings: titles },
        "T3" | "E3" => Proof::T3 { recordings: titles },
        _ => Proof::U {
            reason: titles
                .into_iter()
                .next()
                .unwrap_or_else(|| "cached_auto_link".into()),
        },
    }
}

async fn evidence(state: &AppState, artist: &ArtistRef) -> Result<CachedEvidence, String> {
    let provider = artist.provider.as_str();
    let mut catalog = CatalogEvidence::default();
    let mut is_label = false;
    match provider {
        "spotify" => {
            catalog.releases = bounded(
                "Spotify artist releases",
                state.remote_playlists.navigation_artist_releases(&artist.id),
            )
            .await?
            .into_iter()
            .take(100)
            .map(|album| ReleaseEvidence {
                title: album.title,
                year: album
                    .release_date
                    .as_deref()
                    .and_then(|date| date.get(..4))
                    .and_then(|year| year.parse().ok()),
                track_count: album.total_tracks.and_then(|count| count.try_into().ok()),
                single: album.album_type.as_deref() == Some("single"),
            })
            .collect();
        }
        "youtube-music" | "bandcamp" => {
            let profile = bounded(
                "Artist profile",
                state
                    .artists
                    .get_artist_profile(artist, &ArtistCredentials::default()),
            )
            .await?;
            is_label = profile.artist.artist_type.as_deref() == Some("Label");
            catalog.country = profile.artist.country;
            catalog.genres = profile.genres.into_iter().take(32).collect();
            catalog.external_urls = profile
                .links
                .into_iter()
                .map(|link| link.url)
                .take(64)
                .collect();
            let mut items = profile.releases.items;
            let mut tracks = profile.top_tracks;
            if provider == "youtube-music" {
                for item in items.iter_mut().take(100) {
                    if let Some(cached) = crate::youtube_music::catalog::cached_release_tracks(
                        &state.store,
                        &item.release.id,
                    ) {
                        if item.track_count.is_none() {
                            item.track_count = cached
                                .first()
                                .and_then(|track| track.track_total)
                                .filter(|total| *total as usize == cached.len());
                        }
                        tracks.extend(
                            cached
                                .into_iter()
                                .take(100usize.saturating_sub(tracks.len())),
                        );
                    }
                }
            }
            catalog.releases = releases(items, provider);
            catalog.recordings = tracks.into_iter().take(100).map(recording).collect();
        }
        "musicbrainz" => {
            let page = bounded(
                "MusicBrainz releases",
                state.artists.navigation_musicbrainz_releases(artist),
            )
            .await?;
            catalog.releases = releases(page, provider);
        }
        "discogs" => {
            let credentials = crate::artist_credentials(state.connections.clone()).await?;
            let page = bounded(
                "Discogs releases",
                state
                    .artists
                    .navigation_discogs_releases(artist, &credentials),
            )
            .await?;
            catalog.releases = releases(page, provider);
        }
        "monochrome" => {
            let page = bounded(
                "Monochrome releases",
                state.artists.get_artist_discography(
                    artist,
                    None,
                    &ArtistCredentials::default(),
                ),
            )
            .await?;
            catalog.releases = releases(page.items, provider);
        }
        _ => return Err("Unsupported artist evidence provider".into()),
    }
    if !catalog.bounded() {
        return Err("Artist catalog evidence exceeded its bounds".into());
    }
    Ok(CachedEvidence { is_label, catalog })
}

async fn check_musicbrainz_name_uniqueness(
    state: &AppState,
    name: &str,
    aliases: &[String],
) -> Option<bool> {
    let key = format!("mb-unique:{}", crate::recording_identity::search_fold(name));
    if let Ok(Some(cached)) = state.store.get_provider_cache(EVIDENCE_CACHE, &key) {
        if let Some(unique) = cached["unique"].as_bool() {
            return Some(unique);
        }
    }
    let rows = candidates(state, "musicbrainz", name).await.ok()?;
    let matching = rows
        .iter()
        .filter(|row| {
            row.artist.provider == "musicbrainz"
                && row.artist_type.as_deref() != Some("Label")
                && corroboration::name_matches(name, aliases, &row.name)
        })
        .count();
    let unique = matching == 1;
    let _ = state
        .store
        .set_provider_cache(EVIDENCE_CACHE, &key, &json!({ "unique": unique }), DAY);
    Some(unique)
}

fn direct_cross_ref_candidate(provider: &str, seed: &Seed) -> Option<Candidate> {
    let expected = match provider {
        "discogs" => seed.catalog.external_urls.iter().find_map(|raw| {
            let url = url::Url::parse(raw).ok()?;
            let host = url.host_str()?.to_ascii_lowercase();
            (host == "discogs.com" || host.ends_with(".discogs.com")).then(|| {
                url.path_segments()
                    .and_then(|mut s| s.position(|p| p == "artist").and_then(|_| s.next()))
                    .and_then(|raw_id| raw_id.split('-').next())
                    .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
                    .map(|id| id.to_owned())
            })?
        }),
        "spotify" => seed.catalog.external_urls.iter().find_map(|raw| {
            let url = url::Url::parse(raw).ok()?;
            (url.host_str() == Some("open.spotify.com"))
                .then(|| {
                    url.path()
                        .trim_end_matches('/')
                        .strip_prefix("/artist/")
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned)
                })?
        }),
        "bandcamp" => seed.catalog.external_urls.iter().find_map(|raw| {
            crate::bandcamp_artist_http::native_artist_origin(raw)
                .map(|origin| origin.origin().ascii_serialization())
        }),
        "youtube-music" => seed.catalog.external_urls.iter().find_map(|raw| {
            let url = url::Url::parse(raw).ok()?;
            let host = url.host_str()?.to_ascii_lowercase();
            matches!(
                host.as_str(),
                "music.youtube.com" | "www.youtube.com" | "youtube.com"
            )
            .then(|| {
                url.path()
                    .trim_end_matches('/')
                    .strip_prefix("/channel/")
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned)
            })?
        }),
        _ => None,
    }?;
    Some(Candidate {
        artist: ArtistRef {
            provider: provider.to_owned(),
            id: expected,
        },
        name: seed.name.clone(),
        is_label: false,
        official_channel: false,
        same_name_count_in_provider: 1,
        catalog: None,
    })
}

async fn gather_provider_candidates(
    state: &AppState,
    seed: &Seed,
    provider: &str,
    write_cache: bool,
) -> Result<(Vec<Candidate>, Option<bool>), String> {
    let rows = candidates(state, provider, &seed.name).await?;
    let mut seen = std::collections::HashSet::new();
    let mut matching = Vec::new();
    for row in rows.into_iter().take(5) {
        if row.artist.provider != provider
            || !provider_identity(provider, &row.artist.id)
            || row.artist_type.as_deref() == Some("Label")
            || !corroboration::name_matches(&seed.name, &seed.aliases, &row.name)
            || !seen.insert(row.artist.id.clone())
        {
            continue;
        }
        matching.push(row);
    }
    let same_name_count = matching.len();
    let mut roster: Vec<Candidate> = Vec::new();

    // Cached reads for all matching rows first, plus at most one uncached read
    // per candidate provider (unless multiple candidates remain and preview/unique needs them).
    let mut uncached_indices = Vec::new();
    let mut cached_map = std::collections::HashMap::<usize, CachedEvidence>::new();
    for (idx, row) in matching.iter().enumerate() {
        let evidence_key = json!(row.artist).to_string();
        if let Some(cached) = state
            .store
            .get_provider_cache(EVIDENCE_CACHE, &evidence_key)?
            .and_then(|value| serde_json::from_value::<CachedEvidence>(value).ok())
        {
            cached_map.insert(idx, cached);
        } else {
            uncached_indices.push(idx);
        }
    }

    // Spec: at most one uncached request per candidate provider on page corroboration.
    let fetch_targets = uncached_indices.into_iter().take(1).collect::<Vec<_>>();
    let fetched_rows = stream::iter(fetch_targets.into_iter().map(|idx| {
        let artist = matching[idx].artist.clone();
        async move { (idx, evidence(state, &artist).await) }
    }))
    .buffer_unordered(EVIDENCE_CONCURRENCY)
    .collect::<Vec<_>>()
    .await;

    for (idx, result) in fetched_rows {
        if let Ok(fetched) = result {
            if write_cache {
                let evidence_key = json!(matching[idx].artist).to_string();
                let _ = state.store.set_provider_cache(
                    EVIDENCE_CACHE,
                    &evidence_key,
                    &json!(fetched),
                    DAY,
                );
            }
            cached_map.insert(idx, fetched);
        }
    }

    for (idx, row) in matching.into_iter().enumerate() {
        let cached = cached_map.remove(&idx);
        let official_channel = row.artist_type.as_deref() == Some("Official")
            || row.name.trim_end().ends_with("- Topic");
        roster.push(Candidate {
            artist: row.artist,
            name: row.name,
            is_label: cached.as_ref().is_some_and(|item| item.is_label),
            official_channel,
            same_name_count_in_provider: same_name_count,
            catalog: cached.map(|item| item.catalog),
        });
    }

    let mb_unique = if same_name_count == 1 && seed.catalog.unique_in_anchor_search.is_none() {
        if seed.artist.provider == "musicbrainz" {
            check_musicbrainz_name_uniqueness(state, &seed.name, &seed.aliases).await
        } else {
            None
        }
    } else {
        seed.catalog.unique_in_anchor_search
    };

    Ok((roster, mb_unique))
}

pub(crate) async fn resolve(
    state: &AppState,
    mut seed: Seed,
    provider: String,
) -> Result<Resolution, String> {
    if !provider_identity(&seed.artist.provider, &seed.artist.id)
        || !PROVIDERS.contains(&provider.as_str())
        || seed.artist.provider == provider
        || seed.name.trim().is_empty()
        || seed.name.chars().count() > 120
        || seed.aliases.len() > 32
        || seed.aliases.iter().any(|alias| alias.len() > 512)
        || !seed.catalog.bounded()
    {
        return Err("Invalid artist corroboration request".into());
    }

    let linking_settings = state.store.settings()?.artist_linking;
    let settings_sig = linking_settings.cache_signature();
    let overrides = state.store.artist_overrides(&seed.artist)?;
    if let Some(artist) = overrides
        .links
        .into_iter()
        .find(|artist| artist.provider == provider)
    {
        return Ok(Resolution::ManuallyLinked { artist });
    }

    let now_epoch = chrono::Utc::now().timestamp().max(0) as u64;
    let existing_auto = overrides
        .auto_links
        .into_iter()
        .find(|record| record.artist.provider == provider);
    if let Some(record) = existing_auto.as_ref() {
        if !overrides.unlinks.contains(&record.artist)
            && record.settings_signature == settings_sig
            && now_epoch.saturating_sub(record.verified_at) < REVERIFY_INTERVAL_SECONDS
            && !state
                .store
                .target_linked_to_different_anchor(&seed.artist, &record.artist)?
        {
            return Ok(Resolution::Linked {
                artist: record.artist.clone(),
                evidence: proof_from_auto_record(record),
            });
        }
    }

    if !seed.catalog.readable() {
        return Ok(Resolution::NotLinked);
    }

    // Immediate direct cross-reference (X) from explicit anchor URL relations
    // without needing a provider search (fixes MusicBrainz -> Discogs "Possible match").
    if let Some(direct) = direct_cross_ref_candidate(&provider, &seed) {
        if !overrides.unlinks.contains(&direct.artist)
            && !state
                .store
                .target_linked_to_different_anchor(&seed.artist, &direct.artist)?
        {
            let res = corroboration::resolve_with_settings(
                &seed.name,
                &seed.aliases,
                Some(&seed.artist),
                &provider,
                true,
                false,
                &seed.catalog,
                &[direct],
                &linking_settings,
            );
            if let Resolution::Linked {
                ref artist,
                ref evidence,
            } = res
            {
                let _ = state.store.save_auto_artist_link(
                    &seed.artist,
                    artist,
                    evidence.kind_code(),
                    evidence.matched_titles(),
                    &settings_sig,
                );
                return Ok(res);
            }
        } else if overrides.unlinks.contains(&direct.artist) {
            return Ok(Resolution::ManuallyUnlinked);
        }
    }

    let key = json!([seed.artist, provider, settings_sig]).to_string();
    if existing_auto.is_none() {
        if let Some(cached) = state
            .store
            .get_provider_cache(MATCH_CACHE, &key)?
            .and_then(|value| serde_json::from_value::<Resolution>(value).ok())
        {
            if let Resolution::Linked { ref artist, .. } = cached {
                if state
                    .store
                    .target_linked_to_different_anchor(&seed.artist, artist)?
                {
                    return Ok(Resolution::NotLinked);
                }
            }
            return Ok(apply_unlinks(cached, &overrides.unlinks));
        }
    }

    let (roster, mb_unique) = gather_provider_candidates(state, &seed, &provider, true).await?;
    seed.catalog.unique_in_anchor_search = mb_unique;

    let result = corroboration::resolve_with_settings(
        &seed.name,
        &seed.aliases,
        Some(&seed.artist),
        &provider,
        true,
        false,
        &seed.catalog,
        &roster,
        &linking_settings,
    );

    let result = match result {
        Resolution::Linked {
            ref artist,
            ref evidence,
        } => {
            if overrides.unlinks.contains(artist) {
                Resolution::ManuallyUnlinked
            } else if state
                .store
                .target_linked_to_different_anchor(&seed.artist, artist)?
            {
                Resolution::NotLinked
            } else {
                let saved = state.store.save_auto_artist_link(
                    &seed.artist,
                    artist,
                    evidence.kind_code(),
                    evidence.matched_titles(),
                    &settings_sig,
                )?;
                if saved {
                    result
                } else {
                    Resolution::NotLinked
                }
            }
        }
        Resolution::ContradictionAutoUnlinked { ref artist, .. } => {
            let _ = state
                .store
                .remove_auto_artist_link_on_contradiction(&seed.artist, artist);
            result
        }
        other => other,
    };

    let ttl = if matches!(result, Resolution::Linked { .. }) {
        REVERIFY_INTERVAL_SECONDS
    } else {
        DAY
    };
    state
        .store
        .set_provider_cache(MATCH_CACHE, &key, &json!(result), ttl)?;

    let latest_overrides = state.store.artist_overrides(&seed.artist)?;
    if let Some(artist) = latest_overrides
        .links
        .into_iter()
        .find(|artist| artist.provider == provider)
    {
        return Ok(Resolution::ManuallyLinked { artist });
    }
    Ok(apply_unlinks(result, &latest_overrides.unlinks))
}

/// Read-only preview tool for evaluating linking rules across presets without writing any links.
pub(crate) async fn preview_artist_links(
    state: &AppState,
    anchor: ArtistRef,
    custom_settings: Option<ArtistLinkingSettings>,
) -> Result<ArtistLinkPreview, String> {
    if !provider_identity(&anchor.provider, &anchor.id) {
        return Err("Invalid anchor artist identity".into());
    }
    let credentials = crate::artist_credentials(state.connections.clone()).await?;
    let profile = bounded(
        "Anchor artist profile",
        state.artists.get_artist_profile(&anchor, &credentials),
    )
    .await?;
    let mb_unique = if anchor.provider == "musicbrainz" {
        check_musicbrainz_name_uniqueness(state, &profile.artist.name, &profile.aliases).await
    } else {
        None
    };
    let seed = Seed {
        artist: anchor.clone(),
        name: profile.artist.name.clone(),
        aliases: profile.aliases,
        catalog: CatalogEvidence {
            releases: releases(profile.releases.items, &anchor.provider),
            recordings: profile
                .top_tracks
                .into_iter()
                .take(100)
                .map(recording)
                .collect(),
            external_urls: profile.links.into_iter().map(|l| l.url).take(64).collect(),
            country: profile.artist.country,
            genres: profile.genres.into_iter().take(32).collect(),
            unique_in_anchor_search: mb_unique,
        },
    };
    let target_providers = PROVIDERS
        .iter()
        .copied()
        .filter(|provider| *provider != anchor.provider && *provider != "musicbrainz")
        .collect::<Vec<_>>();
    let evaluated = stream::iter(target_providers.into_iter().map(|provider| {
        let seed_ref = &seed;
        let custom_ref = custom_settings.as_ref();
        async move {
            let (roster, _) = gather_provider_candidates(state, seed_ref, provider, false)
                .await
                .unwrap_or_default();
            let rows = corroboration::preview_candidates(
                &seed_ref.name,
                &seed_ref.aliases,
                Some(&seed_ref.artist),
                provider,
                &seed_ref.catalog,
                &roster,
                custom_ref,
            );
            (provider.to_owned(), rows)
        }
    }))
    .buffer_unordered(EVIDENCE_CONCURRENCY)
    .collect::<Vec<_>>()
    .await;

    let mut providers = BTreeMap::new();
    for (provider, rows) in evaluated {
        providers.insert(provider, rows);
    }
    Ok(ArtistLinkPreview {
        anchor,
        name: seed.name,
        providers,
    })
}

fn apply_unlinks(result: Resolution, unlinks: &[ArtistRef]) -> Resolution {
    match result {
        Resolution::Linked { ref artist, .. } if unlinks.contains(artist) => {
            Resolution::ManuallyUnlinked
        }
        Resolution::Possible { mut artists } => {
            artists.retain(|artist| !unlinks.contains(artist));
            if artists.is_empty() {
                Resolution::ManuallyUnlinked
            } else {
                Resolution::Possible { artists }
            }
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        catalog_artist_corroboration::Proof,
        storage::{artist_links::Decision, Store},
    };

    #[test]
    fn reverse_page_discards_a_cached_link_after_manual_unlink() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("library.sqlite")).unwrap();
        let primary = ArtistRef {
            provider: "musicbrainz".into(),
            id: "a".into(),
        };
        let secondary = ArtistRef {
            provider: "youtube-music".into(),
            id: "b".into(),
        };
        store
            .set_artist_override(&primary, &secondary, Decision::Unlink)
            .unwrap();
        let reverse = store.artist_overrides(&secondary).unwrap();
        let result = Resolution::Linked {
            artist: primary,
            evidence: Proof::I {
                isrcs: vec!["USABC1234567".into()],
            },
        };
        assert_eq!(
            apply_unlinks(result, &reverse.unlinks),
            Resolution::ManuallyUnlinked
        );
    }

    #[test]
    fn preview_candidates_performs_zero_database_writes() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("library.sqlite")).unwrap();
        let anchor = ArtistRef {
            provider: "musicbrainz".into(),
            id: "11111111-1111-4111-8111-111111111111".into(),
        };
        let seed = CatalogEvidence {
            releases: vec![ReleaseEvidence {
                title: "Padre Coraje".into(),
                year: Some(2002),
                track_count: Some(12),
                single: false,
            }],
            unique_in_anchor_search: Some(true),
            ..CatalogEvidence::default()
        };
        let cand = Candidate {
            artist: ArtistRef {
                provider: "youtube-music".into(),
                id: "UCcccccccccccccccccccccc".into(),
            },
            name: "Javier Ruibal".into(),
            same_name_count_in_provider: 1,
            catalog: Some(CatalogEvidence {
                releases: vec![ReleaseEvidence {
                    title: "Padre Coraje".into(),
                    year: Some(2002),
                    track_count: Some(12),
                    single: false,
                }],
                ..CatalogEvidence::default()
            }),
            ..Candidate::default()
        };
        let preview = corroboration::preview_candidates(
            "Javier Ruibal",
            &[],
            Some(&anchor),
            "youtube-music",
            &seed,
            &[cand],
            None,
        );
        assert_eq!(preview.len(), 1);
        assert_eq!(preview[0].balanced, "link:R1");
        assert_eq!(preview[0].strict, "unlinked");
        let overrides = store.artist_overrides(&anchor).unwrap();
        assert!(overrides.links.is_empty());
        assert!(overrides.auto_links.is_empty());
        assert!(overrides.unlinks.is_empty());
    }
}
