//! Navigation-only artist suggestions and Tier 2 provider reads.
use crate::{
    artists::{ArtistCredentials, ArtistRef, ArtistReleaseRef, ArtistSearchResult},
    catalog_artist_corroboration::{
        self as corroboration, Candidate, CatalogEvidence, RecordingEvidence, ReleaseEvidence,
        Resolution,
    },
    catalog_artist_crosswalk,
    discovery::DiscoveryRequest,
    models::Track,
    AppState,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

const DAY: u64 = 24 * 60 * 60;
const MATCH_CACHE: &str = "artists.navigation.corroboration.v1";
const EVIDENCE_CACHE: &str = "artists.navigation.corroboration-evidence.v1";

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

async fn candidates(
    state: &AppState,
    provider: &str,
    query: &str,
) -> Result<Vec<ArtistSearchResult>, String> {
    if !PROVIDERS.contains(&provider) || query.trim().is_empty() || query.chars().count() > 120 {
        return Err("Invalid artist navigation search".into());
    }
    match provider {
        "spotify" => Ok(state
            .remote_playlists
            .navigation_artist_search(query)
            .await?
            .into_iter()
            .map(|row| search_row(provider, row.id, row.name, row.url, row.artwork_url, false))
            .collect()),
        "bandcamp" => {
            let page = state
                .discovery
                .search_source(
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
            Ok(state
                .artists
                .search_artists_for(provider, query, 1, 5, &credentials)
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

async fn evidence(state: &AppState, artist: &ArtistRef) -> Result<CachedEvidence, String> {
    let provider = artist.provider.as_str();
    let mut catalog = CatalogEvidence::default();
    let mut is_label = false;
    match provider {
        "spotify" => {
            catalog.releases = state
                .remote_playlists
                .navigation_artist_releases(&artist.id)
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
            let profile = state
                .artists
                .get_artist_profile(artist, &ArtistCredentials::default())
                .await?;
            is_label = profile.artist.artist_type.as_deref() == Some("Label");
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
            catalog.releases = releases(
                state
                    .artists
                    .navigation_musicbrainz_releases(artist)
                    .await?,
                provider,
            )
        }
        "discogs" => {
            let credentials = crate::artist_credentials(state.connections.clone()).await?;
            catalog.releases = releases(
                state
                    .artists
                    .navigation_discogs_releases(artist, &credentials)
                    .await?,
                provider,
            );
        }
        "monochrome" => {
            catalog.releases = releases(
                state
                    .artists
                    .get_artist_discography(artist, None, &ArtistCredentials::default())
                    .await?
                    .items,
                provider,
            )
        }
        _ => return Err("Unsupported artist evidence provider".into()),
    }
    if !catalog.bounded() {
        return Err("Artist catalog evidence exceeded its bounds".into());
    }
    Ok(CachedEvidence { is_label, catalog })
}

pub(crate) async fn resolve(
    state: &AppState,
    seed: Seed,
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
    let overrides = state.store.artist_overrides(&seed.artist)?;
    if let Some(artist) = overrides
        .links
        .into_iter()
        .find(|artist| artist.provider == provider)
    {
        return Ok(Resolution::ManuallyLinked { artist });
    }
    if !seed.catalog.readable() {
        return Ok(Resolution::NotLinked);
    }
    let key = json!([seed.artist, provider]).to_string();
    if let Some(cached) = state
        .store
        .get_provider_cache(MATCH_CACHE, &key)?
        .and_then(|value| serde_json::from_value::<Resolution>(value).ok())
    {
        return Ok(apply_unlinks(cached, &overrides.unlinks));
    }
    let mut roster = Vec::new();
    let mut requested_evidence = false;
    let mut seen = std::collections::HashSet::new();
    // One bounded provider search, then at most one uncached candidate read.
    let rows = candidates(state, &provider, &seed.name).await?;
    for row in rows.into_iter().take(5) {
        if row.artist.provider != provider
            || !provider_identity(&provider, &row.artist.id)
            || row.artist_type.as_deref() == Some("Label")
            || !corroboration::name_matches(&seed.name, &seed.aliases, &row.name)
            || !seen.insert(row.artist.id.clone())
        {
            continue;
        }
        let evidence_key = json!(row.artist).to_string();
        let mut cached = state
            .store
            .get_provider_cache(EVIDENCE_CACHE, &evidence_key)?
            .and_then(|value| serde_json::from_value::<CachedEvidence>(value).ok());
        if cached.is_none() && !requested_evidence {
            requested_evidence = true;
            if let Ok(fetched) = evidence(state, &row.artist).await {
                state.store.set_provider_cache(
                    EVIDENCE_CACHE,
                    &evidence_key,
                    &json!(fetched),
                    DAY,
                )?;
                cached = Some(fetched);
            }
        }
        roster.push(Candidate {
            artist: row.artist,
            name: row.name,
            is_label: cached.as_ref().is_some_and(|item| item.is_label),
            catalog: cached.map(|item| item.catalog),
        });
    }
    let result = corroboration::resolve(
        &seed.name,
        &seed.aliases,
        &provider,
        true,
        false,
        &seed.catalog,
        &roster,
    );
    let ttl = if matches!(result, Resolution::Linked { .. }) {
        30 * DAY
    } else {
        DAY
    };
    state
        .store
        .set_provider_cache(MATCH_CACHE, &key, &json!(result), ttl)?;
    let overrides = state.store.artist_overrides(&seed.artist)?;
    if let Some(artist) = overrides
        .links
        .into_iter()
        .find(|artist| artist.provider == provider)
    {
        return Ok(Resolution::ManuallyLinked { artist });
    }
    Ok(apply_unlinks(result, &overrides.unlinks))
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
            evidence: Proof::E1 {
                isrcs: vec!["USABC1234567".into()],
            },
        };
        assert_eq!(
            apply_unlinks(result, &reverse.unlinks),
            Resolution::ManuallyUnlinked
        );
    }
}
