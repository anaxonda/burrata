//! Public concert metadata and the ordinary tracks of a tape. Nothing is added to the library:
//! an opened concert's songs are only cached, so they can be used by ID.
use crate::{BoxFuture, CommandError, ErrorCode, ServiceCtx};
use burrata_core::models::Track;
use burrata_providers::{
    relisten::{
        self, calendar_date, playback, CollectionFilter, LiveError, Relisten, ShowDetails,
        ShowFilter, ShowRef, Source, MAX_CURSOR, MAX_OFFSET, MAX_PAGE, MAX_QUERY, MAX_SONGS,
        MAX_VIEWED_SHOWS, PROVIDER,
    },
    setlistfm::{self, SetlistFm},
};
use burrata_store::storage::Store;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};

/// Venue names one collection list may be narrowed to.
const MAX_VENUES: usize = 20;

pub(super) const NAMES: &[&str] = &[
    "search_live_artists",
    "list_live_shows",
    "list_live_venues",
    "get_live_show",
    "search_live_songs",
    "list_live_collections",
    "list_live_collection_shows",
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SearchArtists {
    query: String,
    offset: Option<usize>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListShows {
    artist_id: String,
    date: Option<String>,
    year: Option<u16>,
    venue_id: Option<String>,
    cursor: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListVenues {
    artist_id: String,
    query: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GetShow {
    artist_id: String,
    date: String,
    show_id: String,
    /// The second, slower step: ask setlist.fm for the missing song names.
    #[serde(default)]
    setlist: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SearchSongs {
    artist_id: String,
    query: String,
    offset: Option<usize>,
    limit: Option<usize>,
    #[serde(default)]
    viewed_shows: Vec<ShowRef>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListCollections {}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListCollectionShows {
    collection_id: String,
    query: Option<String>,
    #[serde(default)]
    venues: Vec<String>,
    year_from: Option<u16>,
    year_to: Option<u16>,
    offset: Option<usize>,
    limit: Option<usize>,
}

enum Request {
    Collections,
    CollectionShows(ListCollectionShows),
    Artists(SearchArtists),
    Shows(ListShows),
    Venues(ListVenues),
    Show(GetShow),
    Songs(SearchSongs),
}

fn decode<T: serde::de::DeserializeOwned>(args: Value) -> Result<T, CommandError> {
    serde_json::from_value(args)
        .map_err(|_| CommandError::invalid_argument("Check the concert discovery arguments"))
}

fn query(value: &str) -> bool {
    !value.trim().is_empty()
        && value.chars().count() <= MAX_QUERY
        && !value.chars().any(char::is_control)
}

fn limit(value: Option<usize>, maximum: usize) -> bool {
    value.is_none_or(|limit| (1..=maximum).contains(&limit))
}

fn parse(name: &str, args: Value) -> Result<Request, CommandError> {
    let request = match name {
        "search_live_artists" => Request::Artists(decode(args)?),
        "list_live_shows" => Request::Shows(decode(args)?),
        "list_live_venues" => Request::Venues(decode(args)?),
        "get_live_show" => Request::Show(decode(args)?),
        "search_live_songs" => Request::Songs(decode(args)?),
        "list_live_collections" => {
            decode::<ListCollections>(args)?;
            Request::Collections
        }
        "list_live_collection_shows" => Request::CollectionShows(decode(args)?),
        _ => {
            return Err(CommandError::new(
                ErrorCode::UnknownTool,
                "Unknown concert discovery tool",
            ))
        }
    };
    let valid = match &request {
        Request::Collections => true,
        Request::CollectionShows(args) => {
            relisten::valid_collection_id(&args.collection_id)
                && args.query.as_deref().is_none_or(query)
                && args.venues.len() <= MAX_VENUES
                && args.venues.iter().all(|name| query(name))
                && [args.year_from, args.year_to]
                    .into_iter()
                    .all(|year| year.is_none_or(|year| (1..=9999).contains(&year)))
                && args.offset.is_none_or(|offset| offset <= MAX_OFFSET)
                && limit(args.limit, MAX_PAGE)
        }
        Request::Artists(args) => {
            query(&args.query)
                && args.offset.is_none_or(|offset| offset <= MAX_OFFSET)
                && limit(args.limit, MAX_PAGE)
        }
        Request::Shows(args) => {
            let imported = args
                .venue_id
                .as_ref()
                .is_some_and(|id| id.starts_with("imported_venue_"));
            let by_year = args.year.is_some() && args.venue_id.is_none();
            relisten::valid_artist_id(&args.artist_id)
                && args
                    .year
                    .is_none_or(|year| args.date.is_none() && (1..=9999).contains(&year))
                && args
                    .venue_id
                    .as_deref()
                    .is_none_or(relisten::valid_venue_id)
                && args
                    .date
                    .as_deref()
                    .is_none_or(|date| calendar_date(date).is_some())
                && args.offset.is_none_or(|offset| {
                    offset == 0 || ((imported || by_year) && offset <= MAX_OFFSET)
                })
                && args.cursor.as_deref().is_none_or(|cursor| {
                    !imported
                        && args.date.is_none()
                        && cursor.len() <= MAX_CURSOR
                        && relisten::valid_cursor(cursor)
                        && if args.venue_id.is_none() {
                            args.year.is_none() && relisten::parse_year_cursor(cursor).is_some()
                        } else {
                            true
                        }
                })
                && limit(args.limit, MAX_PAGE)
        }
        Request::Venues(args) => {
            relisten::valid_artist_id(&args.artist_id)
                && args.query.as_deref().is_none_or(query)
                && args.offset.is_none_or(|offset| offset <= MAX_OFFSET)
                && limit(args.limit, MAX_PAGE)
        }
        Request::Show(args) => {
            relisten::valid_artist_id(&args.artist_id)
                && relisten::valid_show_id(&args.show_id)
                && calendar_date(&args.date).is_some()
        }
        Request::Songs(args) => {
            relisten::valid_artist_id(&args.artist_id)
                && query(&args.query)
                && args.offset.is_none_or(|offset| offset <= MAX_OFFSET)
                && limit(args.limit, MAX_SONGS)
                && args.viewed_shows.len() <= MAX_VIEWED_SHOWS
                && args.viewed_shows.iter().all(|show| {
                    relisten::valid_show_id(&show.id) && calendar_date(&show.date).is_some()
                })
        }
    };
    if valid {
        Ok(request)
    } else {
        Err(CommandError::invalid_argument(
            "Check the concert query, IDs, date or page parameters",
        ))
    }
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    args: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let request = parse(name, args)?;
        let relisten = Relisten::shared().map_err(error)?;
        let deadline = Duration::from_secs(12);
        if let Request::Show(args) = &request {
            let detail = tokio::time::timeout(deadline, async {
                let date = calendar_date(&args.date).ok_or(LiveError::Invalid)?;
                relisten
                    .show_details(&args.artist_id, &args.show_id, date)
                    .await
            })
            .await
            .map_err(|_| error(LiveError::Timeout))?
            .map_err(error)?;
            return show(ctx, &detail, args.setlist).await;
        }
        tokio::time::timeout(deadline, execute(relisten, request))
            .await
            .map_err(|_| error(LiveError::Timeout))?
            .map_err(error)
    })
}

/// A concert with each playable song as the ordinary track the page queues, likes and saves.
async fn show(
    ctx: &ServiceCtx,
    detail: &ShowDetails,
    with_setlist: bool,
) -> Result<Value, CommandError> {
    let mut detail = detail.clone();
    let key = setlist_key(ctx, &detail).await;
    let available = key.is_some() && !with_setlist;
    let setlist = match key {
        Some(key) if with_setlist => add_setlist(&mut detail, &key).await,
        _ => None,
    };
    let mut tracks = Vec::new();
    let mut sources = serde_json::to_value(&detail.sources)
        .map_err(|error| CommandError::failed(error.to_string()))?;
    for (position, source) in detail.sources.iter().enumerate() {
        for (index, song) in source.tracks.iter().enumerate() {
            let row = &mut sources[position]["tracks"][index];
            if let Some(url) = &song.title_source {
                row["titleSource"] = json!({"name": "setlist.fm", "url": url});
            }
            if let Some(track) = playback::library_track(&detail, source, index) {
                row["track"] = json!(track);
                tracks.push(track);
            }
        }
    }
    let store = ctx.store.clone();
    keep_songs(store, tracks)
        .await
        .map_err(|error| CommandError::failed(error.to_string()))?
        .map_err(|error| CommandError::failed(error.to_string()))?;
    let mut result = json!({"provider": PROVIDER, "show": detail.show, "sources": sources, "truncated": detail.truncated});
    if let Some(setlist) = setlist {
        result["setlist"] = setlist;
    }
    if available {
        // Names are missing and a key is saved: asking again with `setlist` fills them.
        result["setlistAvailable"] = json!(true);
    }
    Ok(result)
}

/// Caches a concert's songs off the async thread, which has none of the caller's marks: a guest's
/// is set again, so that a guest never replaces a listing the owner already has.
async fn keep_songs(
    store: Arc<Store>,
    tracks: Vec<Track>,
) -> Result<Result<(), String>, tokio::task::JoinError> {
    let party_guest = crate::handlers::GUEST_CATALOG.try_with(|_| ()).is_ok();
    let guest = burrata_store::storage::is_guest_call();
    let keep = move || {
        store.cache_missing_tracks(&tracks)?;
        // Guests read concert listings from their own list, filled by what they opened.
        if guest {
            for track in &tracks {
                store.remember_guest_concert_track(track)?;
            }
        }
        // The songs were saved when the concert opened, before their names were known.
        for track in &tracks {
            if track.provenance["concert"]["titleSource"].is_object()
                && store
                    .get_track(&track.id)?
                    .is_some_and(|saved| setlistfm::unclear(&saved.title))
            {
                store.cache_track(track)?;
            }
        }
        Ok::<_, String>(())
    };
    tokio::task::spawn_blocking(move || {
        if party_guest {
            crate::handlers::GUEST_CATALOG.sync_scope((), keep)
        } else {
            keep()
        }
    })
    .await
}

/// The owner's setlist.fm key, when this concert lacks song names and the caller may use it:
/// the owner only. A paired device that may control playback is not the owner.
async fn setlist_key(ctx: &ServiceCtx, detail: &ShowDetails) -> Option<String> {
    let lacking = |source: &Source| {
        source
            .tracks
            .iter()
            .any(|song| setlistfm::unclear(&song.title))
    };
    // No remote caller at all: the app itself.
    let owner = crate::device_sync::CALLER
        .try_with(|caller| caller.owner)
        .unwrap_or(true);
    if !owner || !crate::dispatch::may_spend() || !detail.sources.iter().any(lacking) {
        return None;
    }
    let connections = ctx.connections.clone();
    tokio::task::spawn_blocking(move || connections.credential("setlistfm"))
        .await
        .ok()?
        .ok()?
}

async fn add_setlist(detail: &mut ShowDetails, key: &str) -> Option<Value> {
    let concert = setlistfm::Concert {
        artist: &detail.artist.name,
        musicbrainz_id: detail.artist.musicbrainz_id.as_deref(),
        date: detail.show.date,
    };
    match SetlistFm::shared().setlists(concert, key).await {
        Ok(setlists) => apply_setlists(detail, setlists),
        Err(message) => Some(json!({"source": "setlist.fm", "error": message})),
    }
}

/// Fill a tape's missing names where venue, count and order fit. Otherwise the setlist is only
/// shown beside it. Names the tape has are never replaced.
fn apply_setlists(detail: &mut ShowDetails, setlists: Vec<setlistfm::Setlist>) -> Option<Value> {
    let venue = detail.show.venue.as_ref().map(|venue| venue.name.clone());
    let venue_fits = |setlist: &setlistfm::Setlist| match (&venue, &setlist.venue) {
        (Some(ours), Some(theirs)) => setlistfm::same_venue(ours, theirs),
        _ => false,
    };
    // Two shows on one day are told apart by the venue.
    let chosen = setlists
        .iter()
        .find(|setlist| venue_fits(setlist))
        .or_else(|| setlists.first())?
        .clone();
    let mut applied = Vec::new();
    if venue_fits(&chosen) {
        for source in &mut detail.sources {
            let titles: Vec<&str> = source
                .tracks
                .iter()
                .map(|song| song.title.as_str())
                .collect();
            if !titles.iter().any(|title| setlistfm::unclear(title)) {
                continue;
            }
            let Some(names) = setlistfm::names_for(&titles, &chosen) else {
                continue;
            };
            for (song, name) in source.tracks.iter_mut().zip(names) {
                if setlistfm::unclear(&song.title) && !setlistfm::unclear(&name) {
                    song.title = name;
                    song.title_source = Some(chosen.url.clone());
                }
            }
            applied.push(source.id.clone());
        }
    }
    Some(
        json!({"source": "setlist.fm", "url": chosen.url, "venue": chosen.venue,
        "songs": chosen.songs, "appliedSourceIds": applied}),
    )
}

async fn execute(relisten: &Relisten, request: Request) -> Result<Value, LiveError> {
    Ok(match request {
        Request::Collections => {
            json!({"provider": PROVIDER, "collections": *relisten.collections().await?})
        }
        Request::CollectionShows(args) => {
            let filter = CollectionFilter {
                query: args.query,
                venues: args.venues,
                year_from: args.year_from,
                year_to: args.year_to,
            };
            let page = relisten
                .list_collection_shows(
                    &args.collection_id,
                    &filter,
                    args.offset.unwrap_or(0),
                    args.limit.unwrap_or(25),
                )
                .await?;
            let mut result = serde_json::to_value(page).map_err(|_| LiveError::InvalidResponse)?;
            result["provider"] = json!(PROVIDER);
            result
        }
        Request::Artists(args) => {
            let (artists, next_offset) = relisten
                .search_artists(
                    &args.query,
                    args.offset.unwrap_or(0),
                    args.limit.unwrap_or(25),
                )
                .await?;
            json!({"provider": PROVIDER, "artists": artists, "truncated": next_offset.is_some(), "nextOffset": next_offset})
        }
        Request::Shows(args) => {
            let filter = ShowFilter {
                date: args.date,
                year: args.year,
                venue_id: args.venue_id,
                cursor: args.cursor,
                limit: args.limit.unwrap_or(25),
            };
            let page = relisten
                .list_shows(&args.artist_id, filter, args.offset.unwrap_or(0))
                .await?;
            json!({"provider": PROVIDER, "shows": page.shows, "years": page.years, "truncated": page.truncated,
                "nextCursor": page.next_cursor, "nextOffset": page.next_offset})
        }
        Request::Venues(args) => {
            let (venues, next_offset) = relisten
                .list_venues(
                    &args.artist_id,
                    args.query.as_deref(),
                    args.offset.unwrap_or(0),
                    args.limit.unwrap_or(25),
                )
                .await?;
            json!({"provider": PROVIDER, "venues": venues, "truncated": next_offset.is_some(), "nextOffset": next_offset})
        }
        // Answered with the service context by `show`.
        Request::Show(_) => return Err(LiveError::Invalid),
        Request::Songs(args) => {
            let (coverage, songs, truncated, next_offset) = relisten
                .search_songs(
                    &args.artist_id,
                    &args.query,
                    args.offset.unwrap_or(0),
                    args.limit.unwrap_or(MAX_SONGS),
                    &args.viewed_shows,
                )
                .await?;
            json!({"provider": PROVIDER, "coverage": coverage, "songs": songs, "truncated": truncated, "nextOffset": next_offset})
        }
    })
}

fn error(error: LiveError) -> CommandError {
    let (code, message) = match error {
        LiveError::Invalid => (
            ErrorCode::InvalidArgument,
            "Check the concert query, IDs, date or page parameters",
        ),
        LiveError::NotFound => (
            ErrorCode::NotFound,
            "This concert or artist is unavailable on Relisten",
        ),
        LiveError::Busy => (ErrorCode::Busy, "Relisten is busy. Try again in a moment."),
        LiveError::RateLimited => (
            ErrorCode::RateLimited,
            "Relisten has limited requests. Try again in a moment.",
        ),
        LiveError::Timeout => (ErrorCode::Timeout, "Relisten took too long to respond"),
        LiveError::TooLarge => (
            ErrorCode::ResponseTooLarge,
            "Relisten returned too much concert metadata",
        ),
        LiveError::Unavailable => (
            ErrorCode::OperationFailed,
            "Relisten is temporarily unavailable",
        ),
        LiveError::InvalidResponse => (
            ErrorCode::InvalidResponse,
            "Relisten returned unexpected concert metadata",
        ),
    };
    CommandError::new(code, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_date_ids_and_page_bounds_are_rejected_before_io() {
        let artist = "artist_5yaz7dbkrwdtjk87e7dbd7rvjc";
        let show = "show_4xz8carjkams789sndb05bwwrx";
        for (name, args) in [
            ("search_live_artists", json!({"query":" " })),
            ("search_live_artists", json!({"query":"artist","limit":0})),
            (
                "list_live_shows",
                json!({"artistId":artist,"cursor":"https://example.invalid"}),
            ),
            ("list_live_shows", json!({"artistId":artist,"offset":25})),
            ("list_live_venues", json!({"artistId":"../../catalog"})),
            (
                "get_live_show",
                json!({"artistId":artist,"showId":show,"date":"2019-02-29"}),
            ),
            (
                "get_live_show",
                json!({"artistId":artist,"showId":show,"date":"1977-5-08"}),
            ),
            (
                "search_live_songs",
                json!({"artistId":artist,"query":"song","limit":50}),
            ),
            (
                "search_live_songs",
                json!({"artistId":artist,"query":"song","viewedShows":[{"id":show,"date":"not a date"}]}),
            ),
        ] {
            let Err(error) = parse(name, args) else {
                panic!("{name} accepted invalid arguments");
            };
            assert_eq!(error.code, ErrorCode::InvalidArgument);
        }
        assert!(parse(
            "get_live_show",
            json!({"artistId":artist,"showId":show,"date":"2017-05-27"})
        )
        .is_ok());
    }

    #[tokio::test]
    async fn a_guests_concert_never_renames_the_owners_cached_song() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            Store::open(
                &dir.path().join("library.sqlite"),
                Arc::new(burrata_store::hooks::NoopStoreHooks),
            )
            .unwrap(),
        );
        let named = |title: &str| Track {
            id: "relisten:song".into(),
            provider: "relisten".into(),
            provider_id: "song".into(),
            title: title.into(),
            artist: "Band".into(),
            provenance: json!({"concert": {"titleSource": {"name": "setlist.fm"}}}),
            ..Default::default()
        };
        store.cache_missing_tracks(&[named("Track 1")]).unwrap();
        crate::handlers::GUEST_CATALOG
            .scope((), keep_songs(store.clone(), vec![named("Opening")]))
            .await
            .unwrap()
            .unwrap();
        let title = || store.get_track("relisten:song").unwrap().unwrap().title;
        assert_eq!(title(), "Track 1");
        keep_songs(store.clone(), vec![named("Opening")])
            .await
            .unwrap()
            .unwrap();
        assert_eq!(title(), "Opening");
    }
}
