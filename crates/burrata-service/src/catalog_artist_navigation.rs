//! Navigation-only artist suggestions, incremental Tier 2 linking, and preview evaluation.
use crate::ServiceCtx;
use burrata_core::models::Track;
use burrata_providers::{
    artist_alias_discovery, artists,
    artists::{ArtistCredentials, ArtistRef, ArtistReleaseRef, ArtistSearchResult},
    catalog_artist_corroboration::{
        self as corroboration, ArtistLinkingSettings, Candidate, CandidatePreview, CatalogEvidence,
        Proof, RecordingEvidence, ReleaseEvidence, Resolution,
    },
    catalog_artist_crosswalk,
    discovery::DiscoveryRequest,
};
use futures_util::{stream::FuturesUnordered, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::BTreeMap, time::Duration};

const DAY: u64 = 24 * 60 * 60;
const REVERIFY_INTERVAL_SECONDS: u64 = 7 * DAY;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
// Anchor profile reads page MusicBrainz release groups at its 1 req/s limit.
const ANCHOR_PROFILE_TIMEOUT: Duration = Duration::from_secs(25);
const MAX_ALIAS_SEARCHES: usize = 4;
// Name-independent matching reads at most this many differently named candidates per provider.
const MAX_NAME_INDEPENDENT_CANDIDATES: usize = 3;
const EVIDENCE_CONCURRENCY: usize = 4;
const EVIDENCE_CACHE: &str = "artists.navigation.corroboration-evidence.v2";

const PROVIDERS: &[&str] = &[
    "musicbrainz",
    "youtube-music",
    "spotify",
    "bandcamp",
    "discogs",
    "monochrome",
];

struct NavigationSources<'a> {
    store: &'a burrata_store::storage::Store,
    artists: &'a burrata_providers::artists::ArtistService,
    connections: &'a std::sync::Arc<burrata_providers::connections::ConnectionManager>,
    remote_playlists: Option<&'a burrata_providers::remote_playlists::RemotePlaylistService>,
    discovery: Option<&'a burrata_providers::discovery::DiscoveryService>,
}

impl<'a> From<&'a ServiceCtx> for NavigationSources<'a> {
    fn from(state: &'a ServiceCtx) -> Self {
        Self {
            store: &state.store,
            artists: &state.artists,
            connections: &state.connections,
            remote_playlists: state.remote_playlists.as_deref(),
            discovery: state.discovery.as_deref(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Suggestion {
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
pub struct Seed {
    pub artist: ArtistRef,
    pub name: String,
    pub aliases: Vec<String>,
    pub catalog: CatalogEvidence,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistLinkPreview {
    pub anchor: ArtistRef,
    pub name: String,
    pub providers: BTreeMap<String, Vec<CandidatePreview>>,
    pub unavailable_providers: Vec<String>,
}

/// Providers that can be read and decided on but never persisted as a saved link.
const READ_ONLY_TARGETS: &[&str] = &["deezer"];

/// Suggestions through these navigation sources need neither an account nor a key.
pub fn public_suggestion_provider(provider: &str) -> bool {
    target_provider(provider) && !matches!(provider, "spotify" | "discogs")
}

fn target_provider(provider: &str) -> bool {
    PROVIDERS.contains(&provider) || READ_ONLY_TARGETS.contains(&provider)
}

fn provider_identity(provider: &str, id: &str) -> bool {
    (PROVIDERS.contains(&provider)
        || (READ_ONLY_TARGETS.contains(&provider) && id.bytes().all(|b| b.is_ascii_digit())))
        && !id.is_empty()
        && id.len() <= 512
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
        name_aliases: Vec::new(),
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
    bounded_for(REQUEST_TIMEOUT, label, fut).await
}

async fn bounded_for<T>(
    timeout: Duration,
    label: &str,
    fut: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::time::timeout(timeout, fut)
        .await
        .map_err(|_| format!("{label} timed out after {}s", timeout.as_secs()))?
}

async fn candidates(
    state: &NavigationSources<'_>,
    provider: &str,
    query: &str,
) -> Result<(Vec<ArtistSearchResult>, bool), String> {
    if !target_provider(provider) || query.trim().is_empty() || query.chars().count() > 120 {
        return Err("Invalid artist navigation search".into());
    }
    match provider {
        "deezer" => {
            let rows = bounded(
                "Deezer artist search",
                state.artists.deezer_artist_navigation_search(query),
            )
            .await?;
            let complete = rows.len() < 5;
            Ok((rows.into_iter().take(5).collect(), complete))
        }
        "spotify" => {
            let rows = bounded(
                "Spotify artist search",
                state
                    .remote_playlists
                    .ok_or("Spotify is unavailable")?
                    .navigation_artist_search(query),
            )
            .await?;
            let complete = rows.len() < 5;
            Ok((
                rows.into_iter()
                    .map(|row| {
                        search_row(provider, row.id, row.name, row.url, row.artwork_url, false)
                    })
                    .collect(),
                complete,
            ))
        }
        "bandcamp" => {
            let page = bounded(
                "Bandcamp artist search",
                state
                    .discovery
                    .ok_or("Bandcamp is unavailable")?
                    .search_source(
                        DiscoveryRequest {
                            query: query.into(),
                            source_ids: vec![provider.into()],
                            kinds: vec!["artist".into()],
                            cursor: None,
                            limit: Some(5),
                            isrc: None,
                            exact_video_url: false,
                            uploaded: None,
                        },
                        provider,
                    ),
            )
            .await?;
            if !page.warnings.is_empty() && page.results.is_empty() {
                return Err("Bandcamp artist search is unavailable".into());
            }
            let complete = page.complete && page.next_cursor.is_none() && page.results.len() < 5;
            Ok((
                page.results
                    .into_iter()
                    .filter_map(|row| {
                        let url = row.url?;
                        let origin =
                            burrata_providers::bandcamp_artist_http::native_artist_origin(&url)?;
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
                    .collect(),
                complete,
            ))
        }
        _ => {
            let credentials = if provider == "discogs" {
                crate::artist_support::artist_credentials(state.connections.clone()).await?
            } else {
                ArtistCredentials::default()
            };
            let page = bounded(
                "Catalog artist search",
                state.artists.search_artists_for_match(
                    provider,
                    query,
                    1,
                    if provider == "musicbrainz" { 25 } else { 5 },
                    &credentials,
                ),
            )
            .await?;
            if !page.warnings.is_empty() && page.results.is_empty() {
                return Err("Artist search is unavailable".into());
            }
            let complete = !page.has_more
                && page.total.map_or(page.results.len() < 5, |total| {
                    total as usize == page.results.len()
                });
            Ok((page.results, complete))
        }
    }
}

pub async fn suggestions(
    state: &ServiceCtx,
    provider: &str,
    query: &str,
) -> Result<Vec<Suggestion>, String> {
    let rows = if provider == "musicbrainz" {
        bounded(
            "Catalog artist search",
            state.artists.musicbrainz_suggestions(query),
        )
        .await?
    } else {
        candidates(&NavigationSources::from(state), provider, query)
            .await?
            .0
    };
    Ok(rows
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

fn spotify_releases(
    albums: Vec<burrata_providers::remote_playlists::RemoteSpotifyAlbum>,
) -> Vec<ReleaseEvidence> {
    albums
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
        .collect()
}

async fn evidence(
    state: &NavigationSources<'_>,
    artist: &ArtistRef,
) -> Result<CachedEvidence, String> {
    let provider = artist.provider.as_str();
    let mut catalog = CatalogEvidence::default();
    let mut is_label = false;
    match provider {
        "spotify" => {
            catalog.releases = spotify_releases(
                bounded(
                    "Spotify artist releases",
                    state
                        .remote_playlists
                        .ok_or("Spotify is unavailable")?
                        .navigation_artist_releases(&artist.id),
                )
                .await?,
            );
        }
        "youtube-music" | "bandcamp" => {
            let profile = bounded(
                "Artist profile",
                state
                    .artists
                    .get_artist_profile_read_only(artist, &ArtistCredentials::default()),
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
                    if let Some(cached) =
                        burrata_providers::youtube_music::catalog::cached_release_tracks(
                            state.store,
                            &item.release.id,
                        )
                    {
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
            let credentials =
                crate::artist_support::artist_credentials(state.connections.clone()).await?;
            let page = bounded(
                "Discogs releases",
                state
                    .artists
                    .navigation_discogs_releases(artist, &credentials),
            )
            .await?;
            catalog.releases = releases(page, provider);
        }
        "deezer" => {
            catalog.releases = bounded(
                "Deezer releases",
                state.artists.deezer_artist_release_evidence(&artist.id),
            )
            .await?;
        }
        "monochrome" => {
            let page = bounded(
                "Monochrome releases",
                state
                    .artists
                    .get_artist_discography(artist, None, &ArtistCredentials::default()),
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
    state: &NavigationSources<'_>,
    seed: &Seed,
) -> Result<bool, String> {
    let (rows, complete) = bounded(
        "MusicBrainz artist name search",
        state.artists.navigation_musicbrainz_name_search(&seed.name),
    )
    .await?;
    let matches = rows
        .iter()
        .filter(|row| corroboration::name_matches(&seed.name, &[], &row.name))
        .map(|row| row.artist.id.as_str())
        .collect::<std::collections::HashSet<_>>();
    Ok(complete
        && matches.len() == 1
        && (seed.artist.provider != "musicbrainz" || matches.contains(seed.artist.id.as_str())))
}

fn referenced_artists(provider: &str, seed: &Seed) -> Vec<ArtistRef> {
    let prefix = format!(
        "{provider}:{}:",
        if provider == "youtube-music" {
            "channel"
        } else {
            "artist"
        }
    );
    let mut seen = std::collections::HashSet::new();
    corroboration::artist_reference_urls(
        &seed.catalog.external_urls,
        Some(&seed.artist.provider),
        provider,
    )
    .filter_map(|url| {
        let id = if provider == "bandcamp" {
            burrata_providers::bandcamp_artist_http::native_artist_origin(url)?
                .origin()
                .ascii_serialization()
        } else {
            corroboration::canonical_external_url(url)?
                .strip_prefix(&prefix)?
                .to_owned()
        };
        if !provider_identity(provider, &id) || !seen.insert(id.clone()) {
            return None;
        }
        Some(ArtistRef {
            provider: provider.to_owned(),
            id,
        })
    })
    .collect()
}

fn vetted_alias_match(seed: &Seed, row: &ArtistSearchResult, anchor_aliases: &[String]) -> bool {
    if corroboration::name_matches(&seed.name, &[], &row.name) {
        return false;
    }
    if row.artist.provider == "musicbrainz" {
        return row
            .name_aliases
            .iter()
            .any(|alias| artists::exact_musicbrainz_alias(&seed.name, &alias.name));
    }
    anchor_aliases
        .iter()
        .any(|alias| artists::exact_musicbrainz_alias(&row.name, alias))
}

fn native_youtube_music_anchor_url(seed: &Seed, target: &str) -> Option<String> {
    if seed.artist.provider != "youtube-music"
        || target != "musicbrainz"
        || !burrata_providers::youtube_music::catalog::valid_artist_id(&seed.artist.id)
    {
        return None;
    }
    let url = format!("https://music.youtube.com/channel/{}", seed.artist.id);
    seed.catalog.external_urls.contains(&url).then_some(url)
}

async fn gather_provider_candidates(
    state: &NavigationSources<'_>,
    seed: &Seed,
    provider: &str,
    write_cache: bool,
) -> Result<(Vec<Candidate>, bool), String> {
    let (mut rows, mut complete) = if provider == "musicbrainz" {
        bounded(
            "MusicBrainz artist name search",
            state.artists.navigation_musicbrainz_name_search(&seed.name),
        )
        .await?
    } else {
        candidates(state, provider, &seed.name).await?
    };
    let aliases = state
        .artists
        .cached_navigation_musicbrainz_aliases(&seed.artist, &seed.name)?;
    // Keep the normal search first; broaden only for a provider-backed name
    // and bound the additional search to one name per candidate provider.
    // Vetted MusicBrainz names in other scripts or romanisations (see
    // burrata_providers::search_names) are searched too, a few per provider, because a catalog
    // may list the artist only under one of them.
    let mut searched = vec![seed.name.trim().to_lowercase()];
    for alias in aliases
        .iter()
        .filter(|alias| {
            let key = alias.trim().to_lowercase();
            !searched.contains(&key)
        })
        .take(MAX_ALIAS_SEARCHES)
        .cloned()
        .collect::<Vec<_>>()
    {
        searched.push(alias.trim().to_lowercase());
        match candidates(state, provider, &alias).await {
            Ok((more, alias_complete)) => {
                rows.extend(more);
                complete &= alias_complete;
            }
            Err(_) => complete = false,
        }
    }
    let referenced = referenced_artists(provider, seed);
    let missing: Vec<_> = referenced
        .iter()
        .filter(|target| !rows.iter().any(|row| row.artist == **target))
        .cloned()
        .collect();
    // Several artists referenced by the anchor (MusicBrainz often lists duplicate or alias
    // pages): reading each profile is unbounded work and the reference is ambiguous anyway.
    // They enter as unread candidates, so each qualifies by its reference and the decision is
    // "possible", never an error and never a saved link.
    let mut ambiguous_references = Vec::new();
    let missing = if missing.len() > 1 {
        ambiguous_references = missing;
        Vec::new()
    } else {
        missing
    };
    let evidence_budget = usize::from(missing.is_empty() && ambiguous_references.is_empty());
    for direct in ambiguous_references {
        rows.push(search_row(
            provider,
            direct.id.clone(),
            seed.name.clone(),
            String::new(),
            None,
            false,
        ));
    }
    for direct in missing {
        let credentials =
            crate::artist_support::artist_credentials(state.connections.clone()).await?;
        let profile = bounded(
            "Linked artist profile",
            state
                .artists
                .get_artist_profile_read_only(&direct, &credentials),
        )
        .await?;
        if profile.artist.artist != direct {
            return Err("Linked profile returned a different artist ID".into());
        }
        rows.push(profile.artist);
    }
    let mut seen = std::collections::HashSet::new();
    let mut matching = Vec::new();
    // Rows whose names differ from the seed (other script, no vetted alias): only used for the
    // name-independent matching pass, and only when no row matched by name.
    let mut independent = Vec::new();
    for row in rows {
        if row.artist.provider != provider
            || !provider_identity(provider, &row.artist.id)
            || (write_cache && row.artist_type.as_deref() == Some("Label"))
            || !seen.insert(row.artist.id.clone())
        {
            continue;
        }
        if write_cache
            && !corroboration::name_matches(&seed.name, &[], &row.name)
            && !vetted_alias_match(seed, &row, &aliases)
            && !referenced.contains(&row.artist)
        {
            independent.push(row);
            continue;
        }
        matching.push(row);
    }
    let name_independent_pool = write_cache && matching.is_empty() && !independent.is_empty();
    if name_independent_pool {
        matching.extend(
            independent
                .into_iter()
                .take(MAX_NAME_INDEPENDENT_CANDIDATES),
        );
    }
    let same_name_count = matching
        .iter()
        .filter(|row| {
            corroboration::name_matches(&seed.name, &[], &row.name)
                || vetted_alias_match(seed, row, &aliases)
        })
        .count();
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

    let limit = if name_independent_pool {
        matching.len()
    } else if write_cache {
        evidence_budget
    } else {
        matching.len()
    };
    let native_url = native_youtube_music_anchor_url(seed, provider);
    let mut reverse_matches = std::collections::HashSet::new();
    if let Some(url) = native_url.as_deref() {
        let reverse_lookup = if write_cache && evidence_budget > 0 {
            uncached_indices
                .first()
                .copied()
                .or_else(|| (!matching.is_empty()).then_some(0))
        } else {
            None
        };
        for (idx, row) in matching.iter().enumerate() {
            let found = match state
                .artists
                .cached_musicbrainz_native_youtube_music_link(&row.artist, url)
            {
                Some(found) => found,
                None if reverse_lookup == Some(idx) => bounded(
                    "MusicBrainz native YouTube Music relationship",
                    state
                        .artists
                        .musicbrainz_native_youtube_music_link(&row.artist, url),
                )
                .await
                .unwrap_or(false),
                None => false,
            };
            if found {
                reverse_matches.insert(idx);
            }
        }
    }
    for idx in uncached_indices.into_iter().take(limit) {
        if reverse_matches.contains(&idx) {
            // Proof X is enough for this eligible candidate. Do not cache an
            // incomplete release catalogue or spend another candidate's slot.
            continue;
        }
        let artist = &matching[idx].artist;
        let fetched = match evidence(state, artist).await {
            Ok(fetched) => fetched,
            Err(error) if write_cache => return Err(error),
            Err(_) => continue,
        };
        if write_cache {
            let evidence_key = json!(artist).to_string();
            let _ =
                state
                    .store
                    .set_provider_cache(EVIDENCE_CACHE, &evidence_key, &json!(fetched), DAY);
        }
        cached_map.insert(idx, fetched);
    }

    for (idx, row) in matching.into_iter().enumerate() {
        let mut cached = cached_map.remove(&idx);
        if let Some(url) = native_url
            .as_deref()
            .filter(|_| reverse_matches.contains(&idx))
        {
            let evidence = cached.get_or_insert_with(|| CachedEvidence {
                is_label: false,
                catalog: CatalogEvidence::default(),
            });
            evidence.catalog.external_urls.push(url.to_owned());
        }
        let official_channel = row.artist_type.as_deref() == Some("Official")
            || row.name.trim_end().ends_with("- Topic");
        let verified_alias_match = vetted_alias_match(seed, &row, &aliases);
        roster.push(Candidate {
            artist: row.artist,
            name: row.name,
            is_label: row.artist_type.as_deref() == Some("Label")
                || cached.as_ref().is_some_and(|item| item.is_label),
            official_channel,
            verified_alias_match,
            same_name_count_in_provider: if complete {
                same_name_count
            } else {
                same_name_count.max(2)
            },
            catalog: cached.map(|item| item.catalog),
        });
    }

    let provider_unique =
        complete && same_name_count == 1 && !roster.iter().any(|row| row.verified_alias_match);
    Ok((roster, provider_unique))
}

fn include_linked_catalogs(
    state: &NavigationSources<'_>,
    anchor: &ArtistRef,
    target_provider: &str,
    catalog: &mut CatalogEvidence,
) -> Result<(), String> {
    let overrides = state.store.artist_overrides(anchor)?;
    let linked = overrides
        .links
        .into_iter()
        .chain(overrides.auto_links.into_iter().map(|link| link.artist));
    for artist in linked.filter(|artist| artist.provider != target_provider) {
        let key = json!(artist).to_string();
        let Some(linked) = state
            .store
            .get_provider_cache(EVIDENCE_CACHE, &key)?
            .and_then(|value| serde_json::from_value::<CachedEvidence>(value).ok())
            .filter(|evidence| !evidence.is_label && evidence.catalog.bounded())
        else {
            continue;
        };
        catalog.releases.extend(linked.catalog.releases);
        catalog.recordings.extend(linked.catalog.recordings);
        catalog.external_urls.extend(linked.catalog.external_urls);
    }
    Ok(())
}

/// Read a unique directly linked artist. Incoming rows carry the same evidence
/// as outgoing rows, and stale or name-only links cannot anchor another match.
fn verified_direct_artist(
    store: &burrata_store::storage::Store,
    anchor: &ArtistRef,
    provider: &str,
    settings: &str,
    now: u64,
    accepts: impl Fn(&ArtistRef, Option<&Proof>) -> bool,
) -> Result<Option<ArtistRef>, String> {
    let edges = store.direct_artist_links(anchor, provider)?;
    let Some((peer, _)) = edges.first() else {
        return Ok(None);
    };
    if edges.iter().any(|(other, _)| other != peer)
        || store.target_linked_to_different_anchor(anchor, peer)?
        || store.target_linked_to_different_anchor(peer, anchor)?
        || store.artist_overrides(anchor)?.unlinks.contains(peer)
    {
        return Ok(None);
    }
    Ok(edges
        .iter()
        .any(|(_, record)| match record {
            Some(record) => {
                record.settings_signature == settings
                    && now.saturating_sub(record.verified_at) < REVERIFY_INTERVAL_SECONDS
                    && accepts(peer, Some(&record.evidence))
            }
            None => accepts(peer, None),
        })
        .then(|| peer.clone()))
}

/// The sole supported two-edge inference is a verified MusicBrainz artist and
/// its exact official Spotify artist URL paired with a verified YouTube Music
/// identity. Resolve it on read so unlinking any edge immediately affects it.
fn official_spotify_youtube_peer(
    store: &burrata_store::storage::Store,
    source: &ArtistRef,
    name: Option<(&str, &[String])>,
    provider: &str,
    settings: &str,
    now: u64,
) -> Result<Option<Resolution>, String> {
    if !matches!(
        (source.provider.as_str(), provider),
        ("youtube-music", "spotify") | ("spotify", "youtube-music")
    ) {
        return Ok(None);
    }
    let valid_identity = |artist: &ArtistRef| match artist.provider.as_str() {
        "spotify" => burrata_core::spotify_catalog_identity::valid_spotify_id(&artist.id),
        "youtube-music" => burrata_core::youtube_recording_metadata::channel_id(&artist.id),
        _ => false,
    };
    if !valid_identity(source) {
        return Ok(None);
    }
    let strong = |_: &ArtistRef, proof: Option<&Proof>| !matches!(proof, Some(Proof::U { .. }));
    let Some(mb) = verified_direct_artist(store, source, "musicbrainz", settings, now, strong)?
        .filter(|artist| uuid::Uuid::parse_str(&artist.id).is_ok())
    else {
        return Ok(None);
    };
    // The persisted direct proofs already checked provider names. If the
    // caller has a current name and the cached official profile has one too,
    // require them to agree before reusing the proofs.
    let mut official_ids = std::collections::BTreeSet::new();
    if let Some(profile) = store.get_provider_cache("artists.profile.musicbrainz", &mb.id)? {
        if profile["id"].as_str() != Some(mb.id.as_str())
            || name
                .zip(profile["name"].as_str())
                .is_some_and(|((name, aliases), official)| {
                    !corroboration::name_matches(name, aliases, official)
                })
        {
            return Ok(None);
        }
        for raw in profile["relations"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|relation| relation["url"]["resource"].as_str())
        {
            let Ok(url) = url::Url::parse(raw) else {
                continue;
            };
            if url.scheme() != "https"
                || url.host_str() != Some("open.spotify.com")
                || !url.username().is_empty()
                || url.password().is_some()
                || url.port().is_some()
            {
                continue;
            }
            if let Some(id) = url
                .path()
                .trim_end_matches('/')
                .strip_prefix("/artist/")
                .filter(|id| burrata_core::spotify_catalog_identity::valid_spotify_id(id))
            {
                official_ids.insert(id.to_owned());
            }
        }
        if official_ids.len() > 1 {
            return Ok(None);
        }
    }
    let spotify_proof = |spotify: &ArtistRef, proof: Option<&Proof>| {
        let official = format!("spotify:artist:{}", spotify.id);
        let matches_cached = official_ids.contains(&spotify.id);
        (official_ids.is_empty() || matches_cached)
            && (matches!(proof, Some(Proof::X { sources }) if sources.contains(&official))
                || (matches_cached && !matches!(proof, Some(Proof::U { .. }))))
    };
    let Some(spotify) =
        verified_direct_artist(store, &mb, "spotify", settings, now, spotify_proof)?
            .filter(valid_identity)
    else {
        return Ok(None);
    };
    let Some(youtube) = verified_direct_artist(store, &mb, "youtube-music", settings, now, strong)?
        .filter(valid_identity)
    else {
        return Ok(None);
    };
    let candidate = if source == &spotify {
        &youtube
    } else if source == &youtube {
        &spotify
    } else {
        return Ok(None);
    };
    if store.artist_overrides(source)?.unlinks.contains(candidate) {
        return Ok(Some(Resolution::ManuallyUnlinked));
    }
    if store.target_linked_to_different_anchor(source, candidate)?
        || store.target_linked_to_different_anchor(candidate, source)?
    {
        return Ok(None);
    }
    Ok(Some(Resolution::Linked {
        artist: candidate.clone(),
        evidence: Proof::X {
            sources: vec![
                format!("spotify:artist:{}", spotify.id),
                format!("musicbrainz:artist:{}", mb.id),
            ],
        },
    }))
}

pub async fn resolve(
    state: &ServiceCtx,
    seed: Seed,
    provider: String,
) -> Result<Resolution, String> {
    resolve_with_policy(state, seed, provider, true).await
}

async fn resolve_with_policy(
    state: &ServiceCtx,
    mut seed: Seed,
    provider: String,
    persist: bool,
) -> Result<Resolution, String> {
    let sources = NavigationSources::from(state);
    let state = &sources;
    if !provider_identity(&seed.artist.provider, &seed.artist.id)
        || !target_provider(&provider)
        || (persist && !PROVIDERS.contains(&provider.as_str()))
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
        if (persist || !matches!(record.evidence, Proof::U { .. }))
            && !overrides.unlinks.contains(&record.artist)
            && record.settings_signature == settings_sig
            && now_epoch.saturating_sub(record.verified_at) < REVERIFY_INTERVAL_SECONDS
            && !state
                .store
                .target_linked_to_different_anchor(&seed.artist, &record.artist)?
        {
            return Ok(Resolution::Linked {
                artist: record.artist.clone(),
                evidence: record.evidence.clone(),
            });
        }
    }

    if let Some(result) = official_spotify_youtube_peer(
        state.store,
        &seed.artist,
        Some((&seed.name, &seed.aliases)),
        &provider,
        &settings_sig,
        now_epoch,
    )? {
        return Ok(result);
    }

    if !seed.catalog.readable() {
        return Ok(Resolution::NotLinked);
    }

    let (roster, provider_unique) =
        gather_provider_candidates(state, &seed, &provider, true).await?;
    include_linked_catalogs(state, &seed.artist, &provider, &mut seed.catalog)?;
    let decide = |catalog: &CatalogEvidence| {
        corroboration::resolve_with_settings(
            &seed.name,
            &seed.aliases,
            Some(&seed.artist),
            &provider,
            true,
            false,
            catalog,
            &roster,
            &linking_settings,
        )
    };
    seed.catalog.unique_in_anchor_search = None;
    let mut result = decide(&seed.catalog);
    // Remote reads can surface candidates, but cannot modify saved links or
    // assert identity from a unique name alone.
    if !persist {
        let result = match result {
            Resolution::Linked {
                artist,
                evidence: Proof::U { .. },
            }
            | Resolution::ContradictionAutoUnlinked { artist, .. } => Resolution::Possible {
                artists: vec![artist],
            },
            Resolution::Linked { ref artist, .. }
                if state
                    .store
                    .target_linked_to_different_anchor(&seed.artist, artist)? =>
            {
                Resolution::NotLinked
            }
            other => other,
        };
        return Ok(apply_unlinks(result, &overrides.unlinks));
    }
    if provider != "musicbrainz"
        && provider_unique
        && matches!(result, Resolution::Possible { .. })
        && linking_settings.effective_rules().allow_unique_name
    {
        seed.catalog.unique_in_anchor_search =
            Some(check_musicbrainz_name_uniqueness(state, &seed).await?);
        result = decide(&seed.catalog);
    }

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
                    evidence,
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
            if let Some(record) = existing_auto.as_ref().filter(|record| {
                record.artist == *artist && matches!(record.evidence, Proof::U { .. })
            }) {
                state.store.remove_auto_artist_link(&seed.artist, record)?;
                result
            } else {
                Resolution::Possible {
                    artists: vec![artist.clone()],
                }
            }
        }
        Resolution::Possible { ref artists } => {
            let complete = roster
                .iter()
                .all(|row| row.is_label || row.catalog.is_some());
            if let Some(record) = existing_auto
                .as_ref()
                .filter(|record| complete && roster.iter().any(|row| row.artist == record.artist))
            {
                if state.store.remove_auto_artist_link(&seed.artist, record)? {
                    Resolution::AutoLinkRemoved {
                        artist: record.artist.clone(),
                        candidates: artists.clone(),
                    }
                } else {
                    result
                }
            } else {
                result
            }
        }
        other => other,
    };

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
#[allow(dead_code)]
pub async fn preview_artist_links(
    state: &ServiceCtx,
    anchor: ArtistRef,
    custom_settings: Option<ArtistLinkingSettings>,
) -> Result<ArtistLinkPreview, String> {
    preview_from_sources(
        &NavigationSources::from(state),
        anchor,
        custom_settings,
        PROVIDERS,
    )
    .await
}

/// Same as [`preview_artist_links`] for callers that hold the services rather
/// than the whole `ServiceCtx` (so no state guard is held across the await).
pub async fn preview_artist_links_with(
    store: &burrata_store::storage::Store,
    artists: &burrata_providers::artists::ArtistService,
    connections: &std::sync::Arc<burrata_providers::connections::ConnectionManager>,
    remote_playlists: &burrata_providers::remote_playlists::RemotePlaylistService,
    discovery: &burrata_providers::discovery::DiscoveryService,
    anchor: ArtistRef,
    custom_settings: Option<ArtistLinkingSettings>,
) -> Result<ArtistLinkPreview, String> {
    let sources = NavigationSources {
        store,
        artists,
        connections,
        remote_playlists: Some(remote_playlists),
        discovery: Some(discovery),
    };
    preview_from_sources(&sources, anchor, custom_settings, PROVIDERS).await
}

async fn preview_from_sources(
    state: &NavigationSources<'_>,
    anchor: ArtistRef,
    settings: Option<ArtistLinkingSettings>,
    providers: &[&str],
) -> Result<ArtistLinkPreview, String> {
    burrata_store::storage::with_read_only_catalog_request(evaluate_preview(
        state, anchor, settings, providers,
    ))
    .await
}

async fn evaluate_preview(
    state: &NavigationSources<'_>,
    anchor: ArtistRef,
    custom_settings: Option<ArtistLinkingSettings>,
    requested_providers: &[&str],
) -> Result<ArtistLinkPreview, String> {
    if !provider_identity(&anchor.provider, &anchor.id) {
        return Err("Invalid anchor artist identity".into());
    }
    let seed = anchor_seed(state, anchor.clone()).await?;
    let overrides = state.store.artist_overrides(&anchor)?;
    let target_providers = requested_providers
        .iter()
        .copied()
        .filter(|provider| *provider != anchor.provider)
        .collect::<Vec<_>>();
    let mut providers = BTreeMap::new();
    let mut unavailable_providers = Vec::new();
    for batch in target_providers.chunks(EVIDENCE_CONCURRENCY) {
        let mut jobs = FuturesUnordered::new();
        for &provider in batch {
            let seed_ref = &seed;
            let custom_ref = custom_settings.as_ref();
            let overrides = &overrides;
            jobs.push(async move {
                let Ok((roster, provider_unique)) =
                    gather_provider_candidates(state, seed_ref, provider, false).await
                else {
                    return (provider.to_owned(), None);
                };
                let mut catalog = seed_ref.catalog.clone();
                if include_linked_catalogs(state, &seed_ref.artist, provider, &mut catalog).is_err()
                {
                    return (provider.to_owned(), None);
                }
                if provider != "musicbrainz" && provider_unique {
                    catalog.unique_in_anchor_search =
                        check_musicbrainz_name_uniqueness(state, seed_ref)
                            .await
                            .ok();
                }
                let mut rows = corroboration::preview_candidates(
                    &seed_ref.name,
                    &seed_ref.aliases,
                    Some(&seed_ref.artist),
                    provider,
                    &catalog,
                    &roster,
                    custom_ref,
                );
                for row in &mut rows {
                    let state_label = if overrides.unlinks.contains(&row.artist) {
                        "manuallyUnlinked"
                    } else if overrides.links.contains(&row.artist) {
                        "manuallyLinked"
                    } else if overrides
                        .links
                        .iter()
                        .any(|artist| artist.provider == provider)
                    {
                        "providerManuallyLinked"
                    } else {
                        match state
                            .store
                            .target_linked_to_different_anchor(&seed_ref.artist, &row.artist)
                        {
                            Ok(true) => "linkedElsewhere",
                            Ok(false) => continue,
                            Err(_) => return (provider.to_owned(), None),
                        }
                    };
                    row.strict = state_label.into();
                    row.balanced = state_label.into();
                    row.relaxed = state_label.into();
                    if row.custom.is_some() {
                        row.custom = Some(state_label.into());
                    }
                }
                (provider.to_owned(), Some(rows))
            });
        }
        while let Some((provider, rows)) = jobs.next().await {
            if let Some(rows) = rows {
                providers.insert(provider, rows);
            } else {
                unavailable_providers.push(provider);
            }
        }
    }
    unavailable_providers.sort();
    Ok(ArtistLinkPreview {
        anchor,
        name: seed.name,
        providers,
        unavailable_providers,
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
        Resolution::AutoLinkRemoved {
            artist,
            mut candidates,
        } => {
            candidates.retain(|candidate| !unlinks.contains(candidate));
            Resolution::AutoLinkRemoved { artist, candidates }
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use burrata_providers::catalog_artist_corroboration::Proof;
    use burrata_store::storage::artist_links::Decision;

    #[test]
    fn native_reverse_relationship_supplies_x_only_after_the_artist_gate() {
        let ytm = ArtistRef {
            provider: "youtube-music".into(),
            id: "UCfWELfxrSN1ryuNWZtXqR3g".into(),
        };
        let mb = ArtistRef {
            provider: "musicbrainz".into(),
            id: "a7f7df4a-77d8-4f12-8acd-5c60c93f4de8".into(),
        };
        let native = format!("https://music.youtube.com/channel/{}", ytm.id);
        let mut seed = Seed {
            artist: ytm.clone(),
            name: "Ryūichi Sakamoto".into(),
            aliases: vec![],
            catalog: CatalogEvidence {
                external_urls: vec![native.clone()],
                ..Default::default()
            },
        };
        assert_eq!(
            native_youtube_music_anchor_url(&seed, "musicbrainz"),
            Some(native.clone())
        );
        seed.catalog.external_urls[0] = format!("https://www.youtube.com/channel/{}", ytm.id);
        assert_eq!(native_youtube_music_anchor_url(&seed, "musicbrainz"), None);
        seed.catalog.external_urls[0] = native.clone();

        let mut result = search_row(
            "musicbrainz",
            mb.id.clone(),
            "坂本龍一".into(),
            String::new(),
            None,
            false,
        );
        let mut row = Candidate {
            artist: mb,
            name: "坂本龍一".into(),
            is_label: false,
            official_channel: false,
            same_name_count_in_provider: 1,
            verified_alias_match: false,
            catalog: Some(CatalogEvidence {
                external_urls: vec![native],
                ..Default::default()
            }),
        };
        let decide = |candidate| {
            corroboration::resolve_with_settings(
                &seed.name,
                &[],
                Some(&seed.artist),
                "musicbrainz",
                true,
                false,
                &seed.catalog,
                &[candidate],
                &ArtistLinkingSettings::default(),
            )
        };
        assert_eq!(decide(row.clone()), Resolution::NotLinked);
        result.name_aliases.push(artists::ArtistNameAlias {
            name: "Ryūichi Sakamoto".into(),
            locale: None,
            primary: true,
        });
        row.verified_alias_match = vetted_alias_match(&seed, &result, &[]);
        assert!(row.verified_alias_match);
        assert!(matches!(
            decide(row.clone()),
            Resolution::Linked {
                evidence: Proof::X { .. },
                ..
            }
        ));
        row.is_label = true;
        assert_eq!(decide(row), Resolution::NotLinked);
    }

    fn artist_bridge_fixture() -> (
        tempfile::TempDir,
        burrata_store::storage::Store,
        ArtistRef,
        ArtistRef,
        ArtistRef,
        String,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let store =
            burrata_engine::storage_open::open_store(&dir.path().join("library.sqlite")).unwrap();
        let mb = ArtistRef {
            provider: "musicbrainz".into(),
            id: "11111111-1111-4111-8111-111111111111".into(),
        };
        let spotify = ArtistRef {
            provider: "spotify".into(),
            id: "1234567890123456789012".into(),
        };
        let youtube = ArtistRef {
            provider: "youtube-music".into(),
            id: "UC1234567890123456789012".into(),
        };
        let settings = store.settings().unwrap().artist_linking.cache_signature();
        let official = Proof::X {
            sources: vec![format!("spotify:artist:{}", spotify.id)],
        };
        let releases = Proof::R2 {
            releases: vec!["Distinct Release".into(), "Another Release".into()],
        };
        assert!(store
            .save_auto_artist_link(&mb, &spotify, &official, &settings)
            .unwrap());
        assert!(store
            .save_auto_artist_link(&mb, &youtube, &releases, &settings)
            .unwrap());
        (dir, store, mb, spotify, youtube, settings)
    }

    fn bridge_result(
        store: &burrata_store::storage::Store,
        artist: &ArtistRef,
        provider: &str,
        settings: &str,
        now: u64,
    ) -> Option<Resolution> {
        official_spotify_youtube_peer(
            store,
            artist,
            Some(("Fixture Artist", &[])),
            provider,
            settings,
            now,
        )
        .unwrap()
    }

    #[test]
    fn musicbrainz_official_spotify_and_incoming_r2_resolve_both_directions() {
        let (_dir, store, _mb, spotify, youtube, settings) = artist_bridge_fixture();
        let now = chrono::Utc::now().timestamp() as u64;
        for (source, target) in [(&spotify, &youtube), (&youtube, &spotify)] {
            let result = bridge_result(&store, source, &target.provider, &settings, now);
            assert!(
                matches!(result, Some(Resolution::Linked { artist, evidence: Proof::X { .. } }) if artist == *target)
            );
            assert!(store
                .artist_overrides(source)
                .unwrap()
                .auto_links
                .is_empty());
        }
        store
            .set_artist_override(&spotify, &youtube, Decision::Unlink)
            .unwrap();
        assert_eq!(
            bridge_result(&store, &youtube, "spotify", &settings, now),
            Some(Resolution::ManuallyUnlinked)
        );
    }

    #[test]
    fn official_spotify_bridge_rechecks_settings_name_and_ambiguity() {
        let (_dir, store, mb, spotify, youtube, settings) = artist_bridge_fixture();
        let now = chrono::Utc::now().timestamp() as u64;
        let seed = &youtube;
        assert!(bridge_result(&store, seed, "spotify", "different rules", now).is_none());
        assert!(bridge_result(
            &store,
            seed,
            "spotify",
            &settings,
            now + REVERIFY_INTERVAL_SECONDS
        )
        .is_none());
        store
            .set_provider_cache(
                "artists.profile.musicbrainz",
                &mb.id,
                &json!({"id": mb.id, "name": "Another Artist"}),
                DAY,
            )
            .unwrap();
        assert!(bridge_result(&store, seed, "spotify", &settings, now).is_none());
        store
            .set_provider_cache(
                "artists.profile.musicbrainz",
                &mb.id,
                &json!({"id": mb.id, "name": "Fixture Artist"}),
                DAY,
            )
            .unwrap();
        let competing_mb = ArtistRef {
            provider: "musicbrainz".into(),
            id: "22222222-2222-4222-8222-222222222222".into(),
        };
        store
            .set_artist_override(&spotify, &competing_mb, Decision::Link)
            .unwrap();
        assert!(bridge_result(&store, seed, "spotify", &settings, now).is_none());
    }

    #[test]
    fn official_spotify_bridge_does_not_reuse_other_cross_references_or_name_only_links() {
        let (_dir, store, mb, spotify, youtube, settings) = artist_bridge_fixture();
        let now = chrono::Utc::now().timestamp() as u64;
        let seed = &youtube;
        let unrelated = Proof::X {
            sources: vec!["https://example.test/artist".into()],
        };
        assert!(store
            .save_auto_artist_link(&mb, &spotify, &unrelated, &settings)
            .unwrap());
        assert!(bridge_result(&store, seed, "spotify", &settings, now).is_none());
        let official = Proof::X {
            sources: vec![format!("spotify:artist:{}", spotify.id)],
        };
        assert!(store
            .save_auto_artist_link(&mb, &spotify, &official, &settings)
            .unwrap());
        let by_name = Proof::U {
            reason: "unique name".into(),
        };
        assert!(store
            .save_auto_artist_link(&mb, &youtube, &by_name, &settings)
            .unwrap());
        assert!(bridge_result(&store, seed, "spotify", &settings, now).is_none());
    }

    #[test]
    fn vetted_musicbrainz_aliases_work_in_both_directions_without_transliteration() {
        let mb = ArtistRef {
            provider: "musicbrainz".into(),
            id: "11111111-1111-4111-8111-111111111111".into(),
        };
        let yt = ArtistRef {
            provider: "youtube-music".into(),
            id: "UC1234567890123456789012".into(),
        };
        for (primary, alias, near) in [
            (
                "Αλίκη Βουγιουκλάκη",
                "Aliki Vougiouklaki",
                "Aliki Vougiouklak",
            ),
            ("坂本 龍一", "Ryuichi Sakamoto", "Ryūichi Sakamoto"),
            ("Bulat Okudzhava", "Булат Окуджава", "Булат Акуджава"),
            ("El Hob Quartet", "فرقة الحُب", "فرقة الحب"),
            (
                "밤하늘 앙상블",
                "Bam Haneul Ensemble",
                "Bam Haneul Orchestra",
            ),
            ("नीला आसमान समूह", "Neela Aasman Group", "Nila Aasman Group"),
        ] {
            let to_mb = Seed {
                artist: yt.clone(),
                name: alias.into(),
                aliases: vec![],
                catalog: CatalogEvidence::default(),
            };
            let mut mb_row = search_row(
                "musicbrainz",
                mb.id.clone(),
                primary.into(),
                String::new(),
                None,
                false,
            );
            mb_row.name_aliases.push(artists::ArtistNameAlias {
                name: alias.into(),
                locale: None,
                primary: true,
            });
            assert!(vetted_alias_match(&to_mb, &mb_row, &[]));
            let from_mb = Seed {
                artist: mb.clone(),
                name: primary.into(),
                aliases: vec![near.into()],
                catalog: CatalogEvidence::default(),
            };
            let mut yt_row = search_row(
                "youtube-music",
                yt.id.clone(),
                alias.into(),
                String::new(),
                None,
                false,
            );
            assert!(vetted_alias_match(&from_mb, &yt_row, &[alias.into()]));
            yt_row.name = near.into();
            assert!(!vetted_alias_match(&from_mb, &yt_row, &[alias.into()]));
        }
    }

    #[test]
    fn exact_musicbrainz_alias_without_strong_evidence_stays_possible() {
        let artist = ArtistRef {
            provider: "youtube-music".into(),
            id: "UC1234567890123456789012".into(),
        };
        let release = |title: &str| ReleaseEvidence {
            title: title.into(),
            year: None,
            track_count: None,
            single: false,
        };
        let seed = CatalogEvidence {
            releases: vec![
                release("First Distinctive Album"),
                release("Second Distinctive Album"),
            ],
            unique_in_anchor_search: Some(true),
            ..Default::default()
        };
        let mut row = Candidate {
            artist: artist.clone(),
            name: "Aliki Vougiouklaki".into(),
            is_label: false,
            official_channel: false,
            same_name_count_in_provider: 1,
            verified_alias_match: true,
            catalog: Some(CatalogEvidence::default()),
        };
        let decide = |rows: &[Candidate]| {
            corroboration::resolve_with_settings(
                "Αλίκη Βουγιουκλάκη",
                &[],
                None,
                "youtube-music",
                true,
                false,
                &seed,
                rows,
                &ArtistLinkingSettings::default(),
            )
        };
        assert_eq!(
            decide(&[row.clone()]),
            Resolution::Possible {
                artists: vec![artist.clone()]
            }
        );
        row.catalog.as_mut().unwrap().releases = seed.releases.clone();
        assert!(matches!(
            decide(&[row.clone()]),
            Resolution::Linked {
                evidence: Proof::R2 { .. },
                ..
            }
        ));
        let mut competing = row.clone();
        competing.artist.id = "UCabcdefghijklmnopqrstuv".into();
        assert_eq!(
            decide(&[row, competing.clone()]),
            Resolution::Possible {
                artists: vec![artist, competing.artist]
            }
        );
    }

    #[test]
    fn korean_artist_links_by_vetted_alias_only_with_two_shared_releases() {
        let profile: serde_json::Value = serde_json::from_str(include_str!(
            "../../burrata-providers/tests/fixtures/search-names/cho-yong-pil.json"
        ))
        .unwrap();
        let names = burrata_providers::search_names::musicbrainz_profile_names(&profile);
        let mb = ArtistRef {
            provider: "musicbrainz".into(),
            id: profile["id"].as_str().unwrap().into(),
        };
        let seed = Seed {
            artist: mb.clone(),
            name: "조용필".into(),
            aliases: names.clone(),
            catalog: CatalogEvidence::default(),
        };
        let release = |title: &str| ReleaseEvidence {
            title: title.into(),
            year: None,
            track_count: None,
            single: false,
        };
        let evidence = CatalogEvidence {
            releases: vec![release("Cho Yongpil 3"), release("Hello 19")],
            unique_in_anchor_search: Some(true),
            ..Default::default()
        };
        let row = |provider: &str, id: &str, name: &str, shared: bool| {
            let artist_row =
                search_row(provider, id.into(), name.into(), String::new(), None, false);
            Candidate {
                artist: artist_row.artist.clone(),
                name: name.into(),
                is_label: false,
                official_channel: false,
                same_name_count_in_provider: 1,
                verified_alias_match: vetted_alias_match(&seed, &artist_row, &names),
                catalog: Some(CatalogEvidence {
                    releases: if shared {
                        evidence.releases.clone()
                    } else {
                        vec![release("Unrelated")]
                    },
                    ..Default::default()
                }),
            }
        };
        let decide = |rows: &[Candidate]| {
            corroboration::resolve_with_settings(
                "조용필",
                &names,
                None,
                "spotify",
                true,
                false,
                &evidence,
                rows,
                &ArtistLinkingSettings::default(),
            )
        };
        // The vetted alias reaches the provider's romanised name; two shared releases link it.
        let good = row("spotify", "1234567890123456789012", "Cho Yong Pil", true);
        assert!(good.verified_alias_match);
        assert!(matches!(decide(&[good.clone()]), Resolution::Linked { .. }));
        // The alias alone, without shared releases, is only possible.
        let weak = row("spotify", "1234567890123456789012", "Cho Yong Pil", false);
        assert!(!matches!(decide(&[weak]), Resolution::Linked { .. }));
        // A similar name that is not a MusicBrainz alias is no candidate, even with shared releases.
        let lookalike = row("spotify", "abcdefghijklmnopqrstuv", "Cho Yong Pill", true);
        assert!(!lookalike.verified_alias_match);
        assert!(!matches!(decide(&[lookalike]), Resolution::Linked { .. }));
    }

    #[test]
    fn reverse_page_discards_a_cached_link_after_manual_unlink() {
        let dir = tempfile::tempdir().unwrap();
        let store =
            burrata_engine::storage_open::open_store(&dir.path().join("library.sqlite")).unwrap();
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

    #[tokio::test]
    async fn name_only_search_with_discogs_enabled_requests_each_provider_once() {
        use axum::{routing::get, Json, Router};
        use burrata_providers::connections::{
            ConnectionManager, CredentialStore, MemoryCredentialStore,
        };
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };

        let mb = Arc::new(AtomicUsize::new(0));
        let discogs = Arc::new(AtomicUsize::new(0));
        let artists_seen = mb.clone();
        let suggestions_seen = discogs.clone();
        let app = Router::new()
            .route(
                "/ws/2/artist",
                get(move || {
                    artists_seen.fetch_add(1, Ordering::SeqCst);
                    async { Json(json!({"count":0,"artists":[]})) }
                }),
            )
            .route(
                "/database/search",
                get(move || {
                    suggestions_seen.fetch_add(1, Ordering::SeqCst);
                    async { Json(json!({"pagination":{"pages":1},"results":[]})) }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let store = Arc::new(
            burrata_providers::test_support::open_store(std::path::Path::new(":memory:")).unwrap(),
        );
        let keys = MemoryCredentialStore::new();
        keys.set("discogs", "fixture").unwrap();
        let connections = Arc::new(ConnectionManager::with_keyring(store.clone(), keys));
        assert!(connections.settings().unwrap().discogs_enabled);
        let mut artists = burrata_providers::artists::ArtistService::new(store.clone()).unwrap();
        artists.use_artist_fixture_endpoints(&origin);
        let sources = NavigationSources {
            store: &store,
            artists: &artists,
            connections: &connections,
            remote_playlists: None,
            discovery: None,
        };
        let args = json!({"query":"Fixture","musicbrainzOnly":true});
        let (strict, suggestions) = tokio::join!(
            crate::artist_support::search_artist_payload(&artists, connections.clone(), &args),
            candidates(&sources, "discogs", "Fixture")
        );
        strict.unwrap();
        suggestions.unwrap();
        assert_eq!(mb.load(Ordering::SeqCst), 1);
        assert_eq!(discogs.load(Ordering::SeqCst), 1);
        server.abort();
    }

    #[tokio::test]
    async fn preview_artist_links_keeps_cold_provider_reads_out_of_storage() {
        use axum::{routing::get, Json, Router};
        use std::sync::Arc;

        const MBID: &str = "11111111-1111-4111-8111-111111111111";
        const MONO_ID: &str = "123456789012345678";
        let app = Router::new()
            .route("/ws/2/artist/{id}", get(|| async {
                Json(json!({"id":MBID,"name":"Javier Ruibal","relations":[
                    {"type":"discogs","url":{"resource":"https://www.discogs.com/artist/643508"}}
                ]}))
            }))
            .route("/ws/2/artist", get(|| async {
                Json(json!({"count":1,"artists":[{"id":MBID,"name":"Javier Ruibal"}]}))
            }))
            .route("/ws/2/release-group", get(|| async {
                Json(json!({"release-group-count":1,"release-groups":[{
                    "id":"22222222-2222-4222-8222-222222222222",
                    "title":"Padre Coraje","primary-type":"Album","first-release-date":"2002"
                }]}))
            }))
            .route("/search/artists", get(|| async {
                Json(json!({"artists":[{"artistId":MONO_ID,"displayName":"Javier Ruibal"}]}))
            }))
            .route("/artists/{id}", get(|| async {
                Json(json!({"artist":{"artistId":MONO_ID,"displayName":"Javier Ruibal"},
                    "albums":[{"releaseId":"223456789012345678","title":"Padre Coraje","releaseType":"ALBUM",
                        "artists":[{"artistId":MONO_ID,"displayName":"Javier Ruibal"}]}]}))
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("library.sqlite");
        let store = Arc::new(burrata_engine::storage_open::open_store(&db).unwrap());
        store
            .set_provider_cache(
                "artists.profile.musicbrainz",
                MBID,
                &json!({"expired":true}),
                0,
            )
            .unwrap();
        store
            .set_json_preference(
                "connections",
                &json!({"discogsEnabled":false,"lastfmEnabled":false}),
            )
            .unwrap();
        let connections = Arc::new(burrata_providers::connections::ConnectionManager::new(
            store.clone(),
        ));
        let mut artists = burrata_providers::artists::ArtistService::new(store.clone()).unwrap();
        artists.use_artist_fixture_endpoints(&origin);
        let sources = NavigationSources {
            store: &store,
            artists: &artists,
            connections: &connections,
            remote_playlists: None,
            discovery: None,
        };
        let anchor = ArtistRef {
            provider: "musicbrainz".into(),
            id: MBID.into(),
        };
        let read =
            rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
        let snapshot = || {
            let rows = |sql| {
                let mut query = read.prepare(sql).unwrap();
                let mapped = query.query_map([], |row| row.get::<_, String>(0)).unwrap();
                mapped.collect::<rusqlite::Result<Vec<_>>>().unwrap()
            };
            [
                rows("SELECT json_array(namespace,key,payload,expires_at) FROM provider_cache ORDER BY namespace,key"),
                rows("SELECT json_array(provider,provider_artist_id,artist_id,updated_at) FROM artist_mappings ORDER BY provider,provider_artist_id"),
                rows("SELECT json_array(source_provider,source_id,target_provider,target_id,automatic_evidence) FROM artist_manual_links ORDER BY source_provider,source_id,target_provider"),
                rows("SELECT json_array(first_provider,first_id,second_provider,second_id) FROM artist_manual_unlinks ORDER BY first_provider,first_id,second_provider,second_id"),
                rows("SELECT json_array(key,value) FROM settings ORDER BY key"),
            ]
        };
        let before = snapshot();
        let preview = preview_from_sources(&sources, anchor.clone(), None, &["monochrome"])
            .await
            .unwrap();
        assert!(preview.unavailable_providers.is_empty());
        let [candidate] = preview.providers["monochrome"].as_slice() else {
            panic!("Expected one real provider candidate");
        };
        assert_eq!(candidate.balanced, "link:R1");
        assert!(candidate.catalog_available);
        assert_eq!(snapshot(), before);

        artists
            .get_artist_profile(&anchor, &ArtistCredentials::default())
            .await
            .unwrap();
        let after = snapshot();
        assert!(after[0].len() > before[0].len());
        assert!(after[1].len() > before[1].len());
        server.abort();
    }

    #[test]
    fn preview_candidates_reports_preset_decisions() {
        let dir = tempfile::tempdir().unwrap();
        let store =
            burrata_engine::storage_open::open_store(&dir.path().join("library.sqlite")).unwrap();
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
            verified_alias_match: false,
            catalog: Some(CatalogEvidence {
                releases: vec![ReleaseEvidence {
                    title: "Padre Coraje".into(),
                    year: Some(2002),
                    track_count: Some(12),
                    single: false,
                }],
                ..CatalogEvidence::default()
            }),
            is_label: false,
            official_channel: false,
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

async fn anchor_seed(state: &NavigationSources<'_>, anchor: ArtistRef) -> Result<Seed, String> {
    Ok(if anchor.provider == "spotify" {
        let page = bounded(
            "Spotify artist profile",
            state
                .remote_playlists
                .ok_or("Spotify is unavailable")?
                .browse_artist(&anchor.id, None),
        )
        .await?;
        Seed {
            artist: anchor.clone(),
            name: page.artist.name,
            aliases: Vec::new(),
            catalog: CatalogEvidence {
                releases: spotify_releases(page.albums),
                genres: page.artist.genres.into_iter().take(32).collect(),
                ..CatalogEvidence::default()
            },
        }
    } else {
        let credentials =
            crate::artist_support::artist_credentials(state.connections.clone()).await?;
        let profile = bounded_for(
            ANCHOR_PROFILE_TIMEOUT,
            "Anchor artist profile",
            state
                .artists
                .get_artist_profile_read_only(&anchor, &credentials),
        )
        .await?;
        Seed {
            artist: anchor.clone(),
            name: profile.artist.name,
            aliases: profile.aliases,
            catalog: CatalogEvidence {
                releases: releases(profile.releases.items, &anchor.provider),
                recordings: profile
                    .top_tracks
                    .into_iter()
                    .take(100)
                    .map(recording)
                    .collect(),
                external_urls: profile
                    .links
                    .into_iter()
                    .map(|link| link.url)
                    .take(64)
                    .collect(),
                country: profile.artist.country,
                genres: profile.genres.into_iter().take(32).collect(),
                unique_in_anchor_search: None,
            },
        }
    })
}
/// Remote evidence cannot authorize persistent links. Rebuild it from the provider.
pub async fn corroborate(
    ctx: &ServiceCtx,
    artist: ArtistRef,
    provider: String,
) -> Result<Resolution, String> {
    if !target_provider(&provider) || artist.provider == provider {
        return Err("Invalid target provider".into());
    }
    // Host-independent callers do not send a trusted profile. Use the two
    // current persisted proofs before acquiring a profile or provider session.
    let overrides = ctx.store.artist_overrides(&artist)?;
    if !overrides.links.iter().any(|link| link.provider == provider)
        && !overrides
            .auto_links
            .iter()
            .any(|link| link.artist.provider == provider)
    {
        let settings = ctx.store.settings()?.artist_linking.cache_signature();
        let now = chrono::Utc::now().timestamp().max(0) as u64;
        if let Some(result) =
            official_spotify_youtube_peer(&ctx.store, &artist, None, &provider, &settings, now)?
        {
            return Ok(result);
        }
    }
    let seed = anchor_seed(&NavigationSources::from(ctx), artist).await?;
    resolve_with_policy(ctx, seed, provider, false).await
}
pub async fn crosswalk(
    state: &crate::ServiceCtx,
    artist: artists::ArtistRef,
    name: String,
) -> Result<Vec<artists::ArtistRef>, String> {
    let cached =
        if artist.provider == "spotify" && !burrata_store::storage::is_listening_guest_call() {
            artist_alias_discovery::cached_spotify_musicbrainz_artist(&state.store, &artist.id)
        } else {
            None
        }
        .map(|id| artists::ArtistRef {
            provider: "musicbrainz".into(),
            id,
        })
        .or_else(|| catalog_artist_crosswalk::cached_musicbrainz(&state.store, &artist));
    let mut refs = if artist.provider == "musicbrainz" {
        vec![artist.clone()]
    } else if let Some(cached) = cached {
        vec![cached]
    } else {
        catalog_artist_crosswalk::lookup(&state.artists, &artist, &name).await
    };
    if let Some(mb) = refs.iter().find(|item| item.provider == "musicbrainz") {
        let mut links = state
            .artists
            .catalog_artist_identity_links(mb)
            .await
            .unwrap_or_default();
        let expanded = catalog_artist_crosswalk::expand_youtube_links(&links).await;
        links.extend(expanded);
        links.sort();
        links.dedup();
        if artist.provider != "musicbrainz" {
            if let Some(source_url) =
                catalog_artist_crosswalk::verified_relation_url(&artist, &links)
            {
                catalog_artist_crosswalk::cache_verified_musicbrainz(
                    &state.store,
                    &artist,
                    &mb.id,
                    &source_url,
                );
            }
        }
        for linked in catalog_artist_crosswalk::linked_artist_refs(&links) {
            if linked != artist && !refs.contains(&linked) {
                refs.push(linked);
            }
        }
    }
    if artist.provider == "musicbrainz" {
        refs.retain(|item| item != &artist);
    }
    Ok(refs)
}
