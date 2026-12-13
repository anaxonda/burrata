//! Unified music discovery and track search over `DiscoveryService`.
use crate::{
    args::{str_arg, string_array, usize_arg},
    support::{discovery_cursor_arg, validate_discovery_sources},
    tracks::track_for,
    BoxFuture, CommandError, ErrorCode, ServiceCtx,
};
use burrata_providers::discovery::{DiscoveryPage, DiscoveryRequest, DiscoveryService};
use serde_json::{json, Value};

pub(super) const NAMES: &[&str] = &["discover_music", "search_tracks"];

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let result = match name {
            "discover_music" => {
                let query = str_arg(&a, "query", 500)?;
                let source_ids = if a.get("sourceIds").is_some() {
                    string_array(&a, "sourceIds", 20)?
                } else {
                    vec![]
                };
                let kinds = if a.get("kinds").is_some() {
                    string_array(&a, "kinds", 10)?
                } else {
                    vec![]
                };
                validate_discovery_sources(&source_ids)?;
                if kinds.iter().any(|kind| {
                    ![
                        "artist", "album", "track", "video", "set", "file", "playlist", "profile",
                        "channel",
                    ]
                    .contains(&kind.as_str())
                }) {
                    return Err(CommandError::invalid_argument(
                        "kinds contains an unsupported result kind",
                    ));
                }
                let request = DiscoveryRequest {
                    query,
                    source_ids,
                    kinds,
                    cursor: discovery_cursor_arg(&a)?,
                    limit: usize_arg(&a, "limit", 100)?.or(Some(25)),
                    isrc: a.get("isrc").and_then(Value::as_str).map(str::to_owned),
                    exact_video_url: false,
                    uploaded: None,
                };
                let discovery = DiscoveryService::new(
                    ctx.artists.clone(),
                    ctx.acquisition.clone(),
                    ctx.store.clone(),
                    ctx.connections.clone(),
                );
                if let Some(remote) = ctx.remote_playlists.clone() {
                    discovery.set_remote_service(remote);
                }
                // Connected media servers answer from their own catalog, not the shared providers.
                let (server_ids, other_ids): (Vec<String>, Vec<String>) = request
                    .source_ids
                    .iter()
                    .cloned()
                    .partition(|id| media_server_provider(id).is_some());
                let mut pages = if !server_ids.is_empty() && other_ids.is_empty() {
                    Vec::new()
                } else {
                    let mut shared = request.clone();
                    shared.source_ids = other_ids;
                    discovery.async_shared_search(shared).await
                };
                for id in &server_ids {
                    pages.push(media_server_page(ctx, id, &request));
                }
                let filtered = refine_album_pages(&request.query, &request.kinds, &mut pages);
                let sources = source_statuses(&pages, &filtered);
                for page in &pages {
                    for result in &page.results {
                        if let Some(track) = &result.track {
                            ctx.store.cache_track(track).map_err(CommandError::failed)?;
                        }
                    }
                }
                json!({"pages":pages,"partial":pages.iter().any(|page|!page.complete),"hasWarnings":pages.iter().any(|page|!page.warnings.is_empty()),"sources":sources})
            }
            "search_tracks" => {
                let query = str_arg(&a, "query", 300)?;
                let ids = if a.get("providers").is_some() {
                    string_array(&a, "providers", 20)?
                } else {
                    vec![]
                };
                if ids.iter().any(|id| {
                    ![
                        "library",
                        "musicbrainz",
                        "youtube",
                        "soundcloud",
                        "bandcamp",
                        "soulseek",
                        "monochrome",
                        "beatport",
                        "traxsource",
                    ]
                    .contains(&id.as_str())
                }) {
                    return Err(CommandError::invalid_argument(
                        "Choose a searchable track source or library",
                    ));
                }
                // Beatport and Traxsource are catalog providers outside the discovery sources.
                let (legacy, ids): (Vec<String>, Vec<String>) = ids
                    .into_iter()
                    .partition(|id| id == "beatport" || id == "traxsource");
                let legacy_only = !legacy.is_empty() && ids.is_empty();
                let (mut legacy_tracks, mut legacy_warnings) = (Vec::new(), Vec::new());
                if !legacy.is_empty() {
                    (legacy_tracks, legacy_warnings) =
                        legacy_catalog_search(ctx, &query, &legacy, legacy_only).await?;
                }
                let discovery = DiscoveryService::new(
                    ctx.artists.clone(),
                    ctx.acquisition.clone(),
                    ctx.store.clone(),
                    ctx.connections.clone(),
                );
                let pages = if legacy_only {
                    Vec::new()
                } else {
                    discovery
                        .async_shared_search(DiscoveryRequest {
                            query,
                            source_ids: ids,
                            kinds: vec!["track".into()],
                            cursor: None,
                            limit: Some(50),
                            isrc: None,
                            exact_video_url: false,
                            uploaded: None,
                        })
                        .await
                };
                let mut found = Vec::new();
                let mut seen = std::collections::HashSet::new();
                let mut warnings = legacy_warnings;
                for track in legacy_tracks {
                    if seen.insert(track.id.clone()) {
                        found.push(track);
                    }
                }
                for page in &pages {
                    warnings.extend(page.warnings.clone());
                    for result in &page.results {
                        if let Some(track) = &result.track {
                            if seen.insert(track.id.clone()) && found.len() < 100 {
                                found.push(
                                    ctx.store.cache_track(track).map_err(CommandError::failed)?,
                                );
                            }
                        }
                    }
                }
                json!({"items":found.into_iter().map(|t| track_for(ctx.caller, t)).collect::<Vec<_>>(),"warnings":warnings,"pages":pages,"partial":pages.iter().any(|page|!page.complete)})
            }
            _ => {
                return Err(CommandError::new(
                    ErrorCode::UnknownTool,
                    format!("Unknown tool: {name}"),
                ));
            }
        };
        Ok(result)
    })
}

/// Minimum share of the query's words an album result's title and artist must
/// contain for an "artist album" query. Deliberately conservative: only results
/// that share almost nothing with the query are dropped.
const ALBUM_RELEVANCE_MIN: f64 = 0.5;

fn words(value: &str) -> Vec<String> {
    burrata_core::matching::normalize(value)
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

/// Share of query words found in the candidate text (0.0 to 1.0).
fn album_relevance(query_words: &[String], title: &str, artist: Option<&str>) -> f64 {
    if query_words.is_empty() {
        return 1.0;
    }
    let mut candidate = words(title);
    if let Some(artist) = artist {
        candidate.extend(words(artist));
    }
    let hits = query_words
        .iter()
        .filter(|word| candidate.iter().any(|c| c == *word))
        .count();
    hits as f64 / query_words.len() as f64
}

/// A query reads like "artist album" when it has at least three words or an
/// explicit separator. Single names and two-word queries are never filtered.
fn looks_like_artist_album(query: &str) -> bool {
    words(query).len() >= 3 || query.contains(" - ") || query.to_lowercase().contains(" by ")
}

/// For album searches shaped like "artist album", rank album rows by title and
/// artist similarity (stable, so ties keep source order) and drop rows that are
/// clearly unrelated. A page whose album rows would all be dropped is left
/// untouched. Returns `(source_id, dropped_count)` per page.
fn refine_album_pages(
    query: &str,
    kinds: &[String],
    pages: &mut [DiscoveryPage],
) -> Vec<(String, usize)> {
    let mut dropped = Vec::new();
    if !kinds.iter().any(|kind| kind == "album") || !looks_like_artist_album(query) {
        return pages
            .iter()
            .map(|page| (page.source_id.clone(), 0))
            .collect();
    }
    let query_words = words(query);
    for page in pages.iter_mut() {
        let scores = page
            .results
            .iter()
            .map(|r| {
                (r.kind == "album")
                    .then(|| album_relevance(&query_words, &r.title, r.subtitle.as_deref()))
            })
            .collect::<Vec<_>>();
        let albums = scores.iter().flatten().count();
        let keepable = scores
            .iter()
            .flatten()
            .filter(|score| **score >= ALBUM_RELEVANCE_MIN)
            .count();
        let mut count = 0;
        if albums > 0 && keepable > 0 {
            let mut keyed = std::mem::take(&mut page.results)
                .into_iter()
                .zip(scores)
                .filter(|(_, score)| score.is_none_or(|score| score >= ALBUM_RELEVANCE_MIN))
                .collect::<Vec<_>>();
            count = albums - keepable;
            // Rank only the album rows among themselves; other kinds keep their slots.
            let mut ranked = keyed
                .iter()
                .filter_map(|(r, score)| score.map(|score| (r.clone(), score)))
                .collect::<Vec<_>>();
            ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
            let mut ranked = ranked.into_iter();
            for (row, score) in keyed.iter_mut() {
                if score.is_some() {
                    if let Some((next, _)) = ranked.next() {
                        *row = next;
                    }
                }
            }
            page.results = keyed.into_iter().map(|(row, _)| row).collect();
        }
        dropped.push((page.source_id.clone(), count));
    }
    dropped
}

/// Additive per-source report: `{id, status: ok|timeout|error, count}`.
fn source_statuses(pages: &[DiscoveryPage], dropped: &[(String, usize)]) -> Vec<Value> {
    pages
        .iter()
        .enumerate()
        .map(|(index, page)| {
            let timed_out = page.warnings.iter().any(|warning| {
                let warning = warning.to_lowercase();
                warning.contains("timed out") || warning.contains("timeout")
            });
            let status = if timed_out {
                "timeout"
            } else if !page.warnings.is_empty() && page.results.is_empty() {
                "error"
            } else {
                "ok"
            };
            let mut entry = json!({"id":page.source_id,"status":status,"count":page.results.len()});
            if let Some((_, count)) = dropped.get(index).filter(|(_, count)| *count > 0) {
                entry["filteredUnrelated"] = json!(count);
            }
            entry
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn media_server_sources_map_to_their_protocol() {
        assert_eq!(super::media_server_provider("jellyfin"), Some("jellyfin"));
        assert_eq!(super::media_server_provider("navidrome"), Some("subsonic"));
        assert_eq!(super::media_server_provider("subsonic"), Some("subsonic"));
        assert_eq!(super::media_server_provider("spotify"), None);
    }

    #[test]
    fn a_media_server_page_lists_playable_tracks_or_warns() {
        let track = serde_json::to_value(burrata_core::models::Track {
            id: "jellyfin:a.b".into(),
            provider: "jellyfin".into(),
            provider_id: "a.b".into(),
            title: "Song".into(),
            artist: "Band".into(),
            ..Default::default()
        })
        .unwrap();
        let page = super::server_page("jellyfin", Ok(serde_json::json!({"tracks": [track]})));
        assert_eq!(page.source_id, "jellyfin");
        assert_eq!(page.results.len(), 1);
        assert_eq!(page.results[0].kind, "track");
        assert_eq!(page.results[0].track.as_ref().unwrap().id, "jellyfin:a.b");
        assert!(page.warnings.is_empty());
        let down = super::server_page("jellyfin", Err("not connected".into()));
        assert!(down.results.is_empty());
        assert_eq!(down.warnings, vec!["jellyfin: not connected".to_owned()]);
    }

    use super::*;
    use burrata_providers::discovery::DiscoveryResult;

    fn album(source: &str, title: &str, artist: &str) -> DiscoveryResult {
        DiscoveryResult {
            id: format!("{source}:{title}"),
            kind: "album".into(),
            source_id: source.into(),
            title: title.into(),
            subtitle: Some(artist.into()),
            url: None,
            artwork_url: None,
            track: None,
            data: Value::Null,
        }
    }
    fn page(source: &str, results: Vec<DiscoveryResult>, warnings: &[&str]) -> DiscoveryPage {
        DiscoveryPage {
            source_id: source.into(),
            results,
            next_cursor: None,
            complete: true,
            progress: None,
            warnings: warnings.iter().map(|w| w.to_string()).collect(),
        }
    }
    fn titles(page: &DiscoveryPage) -> Vec<&str> {
        page.results.iter().map(|r| r.title.as_str()).collect()
    }
    fn kinds() -> Vec<String> {
        vec!["album".into()]
    }

    #[test]
    fn artist_album_query_drops_unrelated_and_ranks_by_similarity() {
        let mut pages = vec![page(
            "spotify",
            vec![
                album("spotify", "Greatest Hits", "Some Band"),
                album("spotify", "Computer World", "Radiohead Tribute"),
                album("spotify", "OK Computer", "Radiohead"),
            ],
            &[],
        )];
        let dropped = refine_album_pages("Radiohead OK Computer", &kinds(), &mut pages);
        assert_eq!(titles(&pages[0]), ["OK Computer", "Computer World"]);
        assert_eq!(dropped, [("spotify".into(), 1)]);
    }

    #[test]
    fn short_queries_other_kinds_and_all_unrelated_pages_are_untouched() {
        let rows = || {
            vec![
                album("a", "Greatest Hits", "Some Band"),
                album("a", "Other", "Someone"),
            ]
        };
        for (query, requested) in [
            ("Radiohead", kinds()),
            ("Kind Blue", kinds()),
            ("Miles Davis Kind of Blue", vec!["track".into()]),
            ("Miles Davis Kind of Blue", kinds()),
        ] {
            let mut pages = vec![page("a", rows(), &[])];
            let dropped = refine_album_pages(query, &requested, &mut pages);
            assert_eq!(titles(&pages[0]), ["Greatest Hits", "Other"], "{query}");
            assert_eq!(dropped[0].1, 0);
        }
    }

    #[test]
    fn source_statuses_report_ok_timeout_and_error_additively() {
        let pages = vec![
            page("spotify", vec![album("spotify", "A", "B")], &[]),
            page("discogs", vec![], &["discogs: search timed out"]),
            page("musicbrainz", vec![], &["HTTP 503"]),
            page("bandcamp", vec![album("bandcamp", "A", "B")], &["note"]),
        ];
        let dropped = vec![
            ("spotify".into(), 2),
            ("discogs".into(), 0),
            ("musicbrainz".into(), 0),
            ("bandcamp".into(), 0),
        ];
        let statuses = source_statuses(&pages, &dropped);
        assert_eq!(
            statuses,
            vec![
                json!({"id":"spotify","status":"ok","count":1,"filteredUnrelated":2}),
                json!({"id":"discogs","status":"timeout","count":0}),
                json!({"id":"musicbrainz","status":"error","count":0}),
                json!({"id":"bandcamp","status":"ok","count":1}),
            ]
        );
    }
}

/// Beatport and Traxsource search, plus the saved library rows matching every word of the query.
/// Returns the rows and the providers' errors; it fails only when nothing was found and a provider errored.
async fn legacy_catalog_search(
    ctx: &ServiceCtx,
    query: &str,
    provider_ids: &[String],
    with_library: bool,
) -> Result<(Vec<burrata_core::models::Track>, Vec<String>), CommandError> {
    let query = query.trim();
    if query.is_empty() || query.chars().count() > 300 {
        return Err(CommandError::invalid_argument(
            "Search must contain 1-300 characters",
        ));
    }
    let mut result = Vec::new();
    let mut errors = Vec::new();
    for id in provider_ids {
        match burrata_providers::providers::provider(id) {
            Ok(provider) => match provider.search_tracks(query).await {
                Ok(tracks) => {
                    for track in tracks {
                        result.push(
                            ctx.store
                                .cache_track(&track)
                                .map_err(CommandError::failed)?,
                        );
                    }
                }
                Err(error) => errors.push(error),
            },
            Err(error) => errors.push(error),
        }
    }
    if with_library {
        let terms: Vec<String> = query
            .to_lowercase()
            .split_whitespace()
            .map(str::to_string)
            .collect();
        for track in ctx
            .store
            .list_tracks("all", None)
            .map_err(CommandError::failed)?
        {
            let haystack = format!(
                "{} {} {} {}",
                track.artist,
                track.title,
                track.version.as_deref().unwrap_or(""),
                track.label.as_deref().unwrap_or("")
            )
            .to_lowercase();
            if terms.iter().all(|term| haystack.contains(term))
                && !result.iter().any(|row| row.id == track.id)
            {
                result.push(track);
            }
        }
    }
    if result.is_empty() && !errors.is_empty() {
        return Err(CommandError::failed(errors.join("; ")));
    }
    Ok((result, errors))
}

/// The media-server protocol behind a discovery source id (Navidrome speaks Subsonic).
fn media_server_provider(source: &str) -> Option<&'static str> {
    match source {
        "jellyfin" => Some("jellyfin"),
        "subsonic" | "navidrome" => Some("subsonic"),
        _ => None,
    }
}

/// A connected media server's catalog as one discovery page (tracks only).
fn media_server_page(ctx: &ServiceCtx, source: &str, request: &DiscoveryRequest) -> DiscoveryPage {
    if !request.kinds.is_empty() && !request.kinds.iter().any(|kind| kind == "track") {
        return server_page(source, Ok(json!({"tracks": []})));
    }
    let provider = media_server_provider(source).unwrap_or("subsonic");
    let limit = request.limit.unwrap_or(25).clamp(1, 100);
    let page = server_page(
        source,
        super::server_library::browse(ctx, provider, &request.query, 0, limit, None)
            .map_err(|error| error.message),
    );
    for result in &page.results {
        if let Some(track) = &result.track {
            let _ = ctx.store.cache_track(track);
        }
    }
    page
}

/// The discovery page for one media-server browse answer.
fn server_page(source: &str, browsed: Result<Value, String>) -> DiscoveryPage {
    let mut page = DiscoveryPage {
        source_id: source.to_owned(),
        results: Vec::new(),
        next_cursor: None,
        complete: true,
        progress: None,
        warnings: Vec::new(),
    };
    let tracks = browsed.and_then(|value| {
        serde_json::from_value::<Vec<burrata_core::models::Track>>(value["tracks"].clone())
            .map_err(|error| error.to_string())
    });
    match tracks {
        Ok(tracks) => {
            for track in tracks {
                page.results
                    .push(burrata_providers::discovery::DiscoveryResult {
                        id: format!("{source}:{}", track.id),
                        kind: "track".into(),
                        source_id: source.to_owned(),
                        title: track.title.clone(),
                        subtitle: (!track.artist.is_empty()).then(|| track.artist.clone()),
                        url: None,
                        artwork_url: None,
                        track: Some(track),
                        data: json!({}),
                    });
            }
        }
        Err(message) => page.warnings.push(format!("{source}: {message}")),
    }
    page
}
