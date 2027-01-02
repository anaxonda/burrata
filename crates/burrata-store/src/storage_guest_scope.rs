//! What a listening guest may list. Every row, count, total and order below is computed from the
//! listings the guest's switches permit: the host's saved tracks and the visible media-server
//! catalogs. The owner's entity tables, local file matching, play history, notes and unpermitted
//! listings are never read, so they cannot change an answer.
use super::*;

/// The library sources one guest was given. The default permits nothing.
#[derive(Clone, Copy, Debug, Default)]
pub struct GuestScope {
    pub saved: bool,
    pub jellyfin: bool,
    pub subsonic: bool,
}

/// A page request. Sort and provider names are checked here; anything unknown is refused.
#[derive(Clone, Debug, Default)]
pub struct GuestQuery {
    pub query: Option<String>,
    pub sort: Option<String>,
    pub descending: bool,
    pub provider: Option<String>,
    pub min_duration_seconds: Option<u32>,
    pub max_duration_seconds: Option<u32>,
    pub release: Option<ReleaseWindow>,
    pub limit: usize,
    pub offset: usize,
}

const UNIT: &str = "char(31)";

fn json(path: &str) -> String {
    format!("NULLIF(trim(json_extract(m,'$.{path}')),'')")
}

impl GuestScope {
    /// The `allowed` table: one permitted listing per recording. `m` is the metadata the guest
    /// may see: the host's edits belong to the saved library only.
    fn allowed(self, provider: Option<&str>) -> Result<String> {
        let mut permitted = vec!["0".to_owned()];
        if self.saved {
            permitted.push("l.in_library=1".into());
        }
        for (name, granted) in [("jellyfin", self.jellyfin), ("subsonic", self.subsonic)] {
            if granted {
                permitted.push(format!(
                    "(l.provider='{name}' AND {})",
                    server_library::VISIBLE_TRACK
                ));
            }
        }
        let chosen = match provider {
            None | Some("" | "all" | "personal") => "1".to_owned(),
            Some("none") => "0".to_owned(),
            Some(list) => {
                let parts = list
                    .split(',')
                    .map(|part| match part {
                        "saved" | "__saved__" if self.saved => Ok("l.in_library=1"),
                        "saved" | "__saved__" => Ok("0"),
                        "jellyfin" => Ok("l.provider='jellyfin'"),
                        "subsonic" => Ok("l.provider='subsonic'"),
                        _ => Err("Unsupported source".to_owned()),
                    })
                    .collect::<Result<Vec<_>>>()?;
                parts.join(" OR ")
            }
        };
        let manual = if self.saved {
            "CASE WHEN l.in_library=1 AND r.manual_metadata<>'{}' THEN json_patch(l.metadata,r.manual_metadata) ELSE l.metadata END"
        } else {
            "l.metadata"
        };
        let permitted = permitted.join(" OR ");
        Ok(format!(
            "allowed AS (SELECT * FROM (SELECT l.id AS id,l.provider AS provider,{manual} AS m,
                ROW_NUMBER() OVER (PARTITION BY l.recording_id ORDER BY l.id<>l.recording_id,l.id) AS copy
              FROM catalog_listings l JOIN recordings r ON r.id=l.recording_id
              WHERE ({permitted}) AND ({chosen})) WHERE copy=1)"
        ))
    }
}

/// Artist, album, disc, track, title, id.
fn catalog_order(separator: &str) -> String {
    [
        format!("{} COLLATE TRACK_TEXT", json("artist")),
        format!("{} COLLATE TRACK_TEXT", json("album")),
        "COALESCE(json_extract(m,'$.discNumber'),1)".into(),
        "json_extract(m,'$.trackNumber')".into(),
        format!("{} COLLATE TRACK_TEXT", json("title")),
        "id".into(),
    ]
    .join(separator)
}

/// The list's own order is the catalog order for every scope: the order in which the host saved
/// tracks is as private as when.
fn track_order(request: &GuestQuery, one_album: bool) -> Result<String> {
    let direction = if request.descending { "DESC" } else { "ASC" };
    Ok(match request.sort.as_deref() {
        // An album plays in disc and track order, whoever each track is by.
        None | Some("sourceOrder" | "rank") if one_album => {
            [
                "COALESCE(json_extract(m,'$.discNumber'),1)".to_owned(),
                "json_extract(m,'$.trackNumber')".into(),
                format!("{} COLLATE TRACK_TEXT", json("title")),
                "id".into(),
            ]
            .join(&format!(" {direction},"))
                + &format!(" {direction}")
        }
        None | Some("sourceOrder" | "rank") => {
            format!("{} {direction}", catalog_order(&format!(" {direction},")))
        }
        Some(field @ ("title" | "artist" | "album" | "duration" | "releaseDate")) => {
            let expression =
                crate::track_sort_sql::expression(field, "m").ok_or("Unsupported sort")?;
            format!(
                "({expression}) IS NULL,{expression} {direction},{}",
                catalog_order(",")
            )
        }
        Some("durationSeconds") => {
            let expression =
                crate::track_sort_sql::expression("duration", "m").ok_or("Unsupported sort")?;
            format!(
                "({expression}) IS NULL,{expression} {direction},{}",
                catalog_order(",")
            )
        }
        Some(_) => return Err("Unsupported sort".into()),
    })
}

/// Which album or artist a track belongs to, from the track's own fields.
fn group_key(kind: &str) -> Result<String> {
    let album = json("album");
    let artist = json("artist");
    let album_artist = json("albumArtist");
    let server = json("provenance.serverAlbumId");
    Ok(match kind {
        "album" => format!(
            "CASE WHEN {album} IS NULL THEN NULL WHEN {server} IS NOT NULL THEN provider||{UNIT}||{server}
             ELSE search_fold({album})||{UNIT}||search_fold(COALESCE({album_artist},{artist},'')) END"
        ),
        "artist" => format!("search_fold({artist})"),
        _ => return Err("Unknown library entity kind".into()),
    })
}

fn like_text(query: Option<&str>) -> String {
    burrata_core::text_fold::search_fold(query.unwrap_or_default().trim())
}

impl Store {
    pub fn guest_tracks_page(
        &self,
        scope: GuestScope,
        request: &GuestQuery,
    ) -> Result<(Vec<Track>, usize)> {
        self.guest_track_rows(scope, request, None)
    }

    /// The tracks of an album or artist this guest was listed by [`Store::guest_entities`].
    pub fn guest_entity_tracks(
        &self,
        scope: GuestScope,
        id: &str,
        request: &GuestQuery,
    ) -> Result<(Vec<Track>, usize)> {
        let (kind, member) = id
            .strip_prefix("guest-")
            .and_then(|id| id.split_once(':'))
            .ok_or("Unknown library entity")?;
        self.guest_track_rows(scope, request, Some((group_key(kind)?, kind, member)))
    }

    fn guest_track_rows(
        &self,
        scope: GuestScope,
        request: &GuestQuery,
        group: Option<(String, &str, &str)>,
    ) -> Result<(Vec<Track>, usize)> {
        let allowed = scope.allowed(request.provider.as_deref())?;
        let search = like_text(request.query.as_deref());
        let title = json("title");
        let artist = json("artist");
        let album = json("album");
        let version = json("version");
        let genre = json("genre");
        let duration = crate::track_sort_sql::duration_expression("m");
        let mut filter = format!(
            "(?1='' OR instr(search_fold(COALESCE({title},'')),?1)>0 OR instr(search_fold(COALESCE({artist},'')),?1)>0
              OR instr(search_fold(COALESCE({album},'')),?1)>0 OR instr(search_fold(COALESCE({version},'')),?1)>0
              OR instr(search_fold(COALESCE({genre},'')),?1)>0)
             AND (?2 IS NULL OR CAST(({duration}) AS INTEGER)>=?2)
             AND (?3 IS NULL OR CAST(({duration}) AS INTEGER)<=?3)"
        );
        if let Some(window) = request.release {
            filter.push_str(" AND ");
            filter.push_str(&crate::track_sort_sql::release_filter("m", window));
        }
        let member = group.as_ref().map(|(_, _, member)| (*member).to_owned());
        if let Some((key, _, _)) = &group {
            filter.push_str(&format!(
                " AND ({key})=(SELECT ({key}) FROM allowed WHERE id=?4)"
            ));
        } else {
            filter.push_str(" AND ?4 IS NULL");
        }
        let one_album = group.as_ref().is_some_and(|(_, kind, _)| *kind == "album");
        let order = track_order(request, one_album)?;
        let conn = self.lock_read_connection()?;
        let bounds = (request.min_duration_seconds, request.max_duration_seconds);
        let mut statement = conn
            .prepare(&format!(
                "WITH {allowed} SELECT id,m,COUNT(*) OVER () FROM allowed WHERE {filter} ORDER BY {order} LIMIT ?5 OFFSET ?6"
            ))
            .map_err(err)?;
        let rows = statement
            .query_map(
                params![
                    search,
                    bounds.0,
                    bounds.1,
                    member,
                    request.limit.clamp(1, 1000) as i64,
                    request.offset.min(1_000_000) as i64
                ],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)? as usize,
                    ))
                },
            )
            .map_err(err)?;
        let mut tracks = Vec::new();
        let mut total = None;
        for row in rows {
            let (id, metadata, count) = row.map_err(err)?;
            total = Some(count);
            let mut track: Track = decode(metadata)?;
            track.id = id;
            // What the host's own use of a track writes into its listing.
            track.date_added = None;
            track.favorite = false;
            track.disposition = None;
            track.local_path = None;
            track.local_availability = String::new();
            track.asset_id = None;
            track.provenance = Default::default();
            tracks.push(track);
        }
        // A page past the end has no row to carry the total.
        let total = match total {
            Some(total) => total,
            None => conn
                .query_row(
                    &format!("WITH {allowed} SELECT COUNT(*) FROM allowed WHERE {filter}"),
                    params![search, bounds.0, bounds.1, member],
                    |row| row.get(0),
                )
                .map_err(err)?,
        };
        Ok((tracks, total))
    }

    /// Albums or artists made only of permitted tracks. Each is named after one of them.
    /// `only` picks one entity by id; `of_artist` keeps the tracks of one listed artist. Entities
    /// carry no artwork address (a server's may hold its location or key): covers come from the
    /// guest artwork route by the track id inside the entity id.
    pub fn guest_entities(
        &self,
        scope: GuestScope,
        kind: &str,
        request: &GuestQuery,
        only: Option<&str>,
        of_artist: Option<&str>,
    ) -> Result<library::LibraryEntityPage> {
        let member = |id: Option<&str>, kind: &str| match id {
            None => Ok(None),
            Some(id) => id
                .strip_prefix(&format!("guest-{kind}:"))
                .map(|member| Some(member.to_owned()))
                .ok_or_else(|| "Unknown library entity".to_owned()),
        };
        let only = member(only, kind)?;
        let of_artist = member(of_artist, "artist")?;
        let allowed = scope.allowed(request.provider.as_deref())?;
        let key = group_key(kind)?;
        let albums = kind == "album";
        let title = if albums {
            json("album")
        } else {
            json("artist")
        };
        let artist = if albums {
            format!("COALESCE({},{},'')", json("albumArtist"), json("artist"))
        } else {
            "''".into()
        };
        let date = json("releaseDate");
        let artist_key = group_key("artist")?;
        let album_key = group_key("album")?;
        let direction = if request.descending { "DESC" } else { "ASC" };
        let order = match request.sort.as_deref() {
            None | Some("name") => format!("name COLLATE TRACK_TEXT {direction}"),
            Some("artist") => format!("artist COLLATE TRACK_TEXT {direction}"),
            Some("year") => format!("year IS NULL,year {direction}"),
            Some("tracks") => format!("tracks {direction}"),
            Some("source") => format!("provider {direction}"),
            Some(_) => return Err("Unsupported sort".into()),
        };
        let grouped = format!(
            "WITH {allowed},
             items AS (SELECT ({key}) AS k,({album_key}) AS album_key,id,provider,{title} AS name,{artist} AS artist,
                 {date} AS date,
                 ROW_NUMBER() OVER (PARTITION BY ({key}) ORDER BY COALESCE(json_extract(m,'$.discNumber'),1),
                     json_extract(m,'$.trackNumber'),id) AS n
               FROM allowed
               WHERE ?3 IS NULL OR ({artist_key})=(SELECT ({artist_key}) FROM allowed WHERE id=?3)),
             totals AS (SELECT k,COUNT(*) AS tracks,COUNT(DISTINCT album_key) AS albums,MIN(date) AS date,
                 MIN(substr(date,1,4)) AS year FROM items WHERE k IS NOT NULL AND k<>''
                 AND (?2 IS NULL OR k=(SELECT ({key}) FROM allowed WHERE id=?2)) GROUP BY k),
             groups AS (SELECT i.id,i.provider,i.name,i.artist,t.date,t.year,t.tracks,t.albums
               FROM totals t JOIN items i ON i.k=t.k AND i.n=1
               WHERE ?1='' OR instr(search_fold(i.name),?1)>0 OR instr(search_fold(i.artist),?1)>0)"
        );
        let search = like_text(request.query.as_deref());
        let conn = self.lock_read_connection()?;
        let mut total = None;
        let mut statement = conn
            .prepare(&format!(
                "{grouped} SELECT id,provider,name,artist,date,tracks,albums,COUNT(*) OVER () FROM groups
                 ORDER BY {order},name COLLATE TRACK_TEXT,artist COLLATE TRACK_TEXT,id LIMIT ?4 OFFSET ?5"
            ))
            .map_err(err)?;
        let items = statement
            .query_map(
                params![
                    search,
                    only,
                    of_artist,
                    request.limit.clamp(1, 200) as i64,
                    request.offset.min(1_000_000) as i64
                ],
                |row| {
                    total = Some(row.get::<_, i64>(7)? as usize);
                    Ok(library::LibraryEntity {
                        id: format!("guest-{kind}:{}", row.get::<_, String>(0)?),
                        kind: kind.to_owned(),
                        provider: row.get(1)?,
                        name: row.get(2)?,
                        artist: row.get(3)?,
                        release_date: row.get(4)?,
                        artwork_url: None,
                        track_count: row.get::<_, i64>(5)? as usize,
                        album_count: if albums {
                            0
                        } else {
                            row.get::<_, i64>(6)? as usize
                        },
                        provider_id: None,
                        source_url: None,
                        total_tracks: None,
                        explicitly_saved: false,
                        saved_track_ids: Vec::new(),
                        aliases: Vec::new(),
                    })
                },
            )
            .map_err(err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(err)?;
        let total = match total {
            Some(total) => total,
            None => conn
                .query_row(
                    &format!("{grouped} SELECT COUNT(*) FROM groups"),
                    params![search, only, of_artist],
                    |row| row.get(0),
                )
                .map_err(err)?,
        };
        Ok(library::LibraryEntityPage {
            items,
            total,
            countries: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(provider: &str, id: &str, title: &str, artist: &str, album: &str) -> Track {
        Track {
            id: format!("{provider}:{id}"),
            provider: provider.into(),
            provider_id: id.into(),
            title: title.into(),
            artist: artist.into(),
            album: Some(album.into()),
            ..Track::default()
        }
    }

    fn open(dir: &std::path::Path) -> Store {
        Store::open_for_test(&dir.join("library.sqlite")).unwrap()
    }

    const SERVER_ONLY: GuestScope = GuestScope {
        saved: false,
        jellyfin: true,
        subsonic: false,
    };
    const SORTS: [&str; 6] = [
        "sourceOrder",
        "title",
        "artist",
        "album",
        "duration",
        "releaseDate",
    ];

    fn page(store: &Store, scope: GuestScope, sort: &str, descending: bool) -> Vec<Track> {
        let request = GuestQuery {
            sort: Some(sort.into()),
            descending,
            limit: 100,
            ..Default::default()
        };
        store.guest_tracks_page(scope, &request).unwrap().0
    }

    /// Everything a guest of `scope` can list, as one comparable string.
    fn visible(store: &Store, scope: GuestScope) -> String {
        let mut seen = String::new();
        for sort in SORTS {
            for descending in [false, true] {
                seen += &serde_json::to_string(&page(store, scope, sort, descending)).unwrap();
            }
        }
        let request = GuestQuery {
            limit: 100,
            ..Default::default()
        };
        for kind in ["album", "artist"] {
            for sort in ["name", "artist", "year", "tracks", "source"] {
                let sorted = GuestQuery {
                    sort: Some(sort.into()),
                    ..request.clone()
                };
                let entities = store
                    .guest_entities(scope, kind, &sorted, None, None)
                    .unwrap();
                seen += &serde_json::to_string(&entities).unwrap();
                for entity in entities.items {
                    let tracks = store
                        .guest_entity_tracks(scope, &entity.id, &request)
                        .unwrap();
                    seen += &serde_json::to_string(&tracks).unwrap();
                }
            }
        }
        seen
    }

    #[test]
    fn a_shared_server_shows_nothing_of_the_hosts_own_library() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(dir.path());
        let mut shared = track(
            "jellyfin",
            "account.one",
            "Server Song",
            "Band",
            "Split Album",
        );
        shared.duration_seconds = Some(200.0);
        shared.release_date = Some("2001-02-03".into());
        let other = track("jellyfin", "account.two", "Another", "Band", "Split Album");
        store
            .replace_server_library_catalog(
                "jellyfin",
                "account",
                "r1",
                &[shared.clone(), other.clone()],
            )
            .unwrap();
        store
            .replace_server_library_catalog(
                "subsonic",
                "account",
                "r1",
                &[track(
                    "subsonic",
                    "account.x",
                    "Unshared Server",
                    "Other",
                    "Other",
                )],
            )
            .unwrap();
        let before = visible(&store, SERVER_ONLY);

        // The host's own copy on the same album, saved, liked, noted, in a playlist and edited.
        let mut own = track("local", "own", "Private Demo", "Band", "Split Album");
        own.duration_seconds = Some(1.0);
        own.release_date = Some("1960-01-01".into());
        own.local_path = Some("/private/demo.flac".into());
        store.save_track(&own).unwrap();
        store.set_favorite(&own, true).unwrap();
        store.set_favorite(&other, true).unwrap();
        store
            .set_note("track", &own.id, "Private Demo", "private note", None)
            .unwrap();
        let playlist = store.create_collection("Private mix").unwrap();
        store
            .append_playlist_entries(&playlist.id, &[own.clone(), shared.clone()])
            .unwrap();
        store.save_track(&shared).unwrap();
        for id in [&own.id, &other.id] {
            store
                .lock_connection()
                .unwrap()
                .execute(
                    "UPDATE recordings SET favorite=1,manual_metadata='{\"title\":\"Aaa private title\",\"bpm\":123}'
                     WHERE id=(SELECT recording_id FROM catalog_listings WHERE id=?1)",
                    [id],
                )
                .unwrap();
        }

        let after = visible(&store, SERVER_ONLY);
        assert_eq!(before, after);
        for (year, offset, expected) in [("1960", 0, 0), ("2001", 0, 1), ("2001", 2, 1)] {
            let request = GuestQuery {
                release: ReleaseWindow::parse(Some(year), Some(year)).unwrap(),
                limit: 1,
                offset,
                ..Default::default()
            };
            let (rows, total) = store.guest_tracks_page(SERVER_ONLY, &request).unwrap();
            assert_eq!(total, expected);
            assert_eq!(rows.len(), usize::from(offset < expected));
        }
        for secret in [
            "Private", "private", "Unshared", "123", "local:", "1960", "/private",
        ] {
            assert!(!after.contains(secret), "{secret}");
        }
        let request = |query: &str| GuestQuery {
            query: Some(query.into()),
            limit: 100,
            ..Default::default()
        };
        assert_eq!(
            store
                .guest_tracks_page(SERVER_ONLY, &request("private"))
                .unwrap()
                .1,
            0
        );
        let albums = store
            .guest_entities(SERVER_ONLY, "album", &request(""), None, None)
            .unwrap();
        assert_eq!((albums.total, albums.items[0].track_count), (1, 2));
        // Ids the guest was never given, and sources it was not granted, list nothing.
        for id in ["guest-album:local:own", "guest-artist:subsonic:account.x"] {
            assert_eq!(
                store
                    .guest_entity_tracks(SERVER_ONLY, id, &request(""))
                    .unwrap()
                    .1,
                0
            );
        }
        for provider in ["saved", "subsonic", "none"] {
            let asked = GuestQuery {
                provider: Some(provider.into()),
                ..request("")
            };
            assert_eq!(
                store.guest_tracks_page(SERVER_ONLY, &asked).unwrap().1,
                0,
                "{provider}"
            );
        }
        assert_eq!(
            store
                .guest_tracks_page(GuestScope::default(), &request(""))
                .unwrap()
                .1,
            0
        );
        // The saved library, when shared, carries the host's titles as the host sees them.
        let saved = GuestScope {
            saved: true,
            ..SERVER_ONLY
        };
        assert!(visible(&store, saved).contains("Aaa private title"));
        // A disconnected or hidden server is empty.
        store
            .lock_connection()
            .unwrap()
            .execute("UPDATE library_server_catalogs SET visible=0", [])
            .unwrap();
        assert_eq!(
            store
                .guest_tracks_page(SERVER_ONLY, &request(""))
                .unwrap()
                .1,
            0
        );
    }

    #[test]
    fn the_lists_own_order_does_not_follow_when_the_host_saved() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(dir.path());
        let scope = GuestScope {
            saved: true,
            ..SERVER_ONLY
        };
        for (id, artist) in [("b", "Beta"), ("c", "Gamma"), ("a", "Alpha")] {
            store
                .save_track(&track("local", id, id, artist, "Album"))
                .unwrap();
        }
        for (descending, expected) in [(false, ["a", "b", "c"]), (true, ["c", "b", "a"])] {
            let titles: Vec<String> = page(&store, scope, "sourceOrder", descending)
                .into_iter()
                .map(|track| track.title)
                .collect();
            assert_eq!(titles, expected);
        }
    }

    #[test]
    fn sorting_paging_unicode_and_unknown_values() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(dir.path());
        let mut tracks: Vec<Track> = ["Éclair", "eagle", "Zebra", "apple", "Same", "Same"]
            .iter()
            .enumerate()
            .map(|(index, title)| {
                let mut track = track(
                    "jellyfin",
                    &format!("account.{index}"),
                    title,
                    "Ärger",
                    "Über",
                );
                track.track_number = Some(10 - index as u32);
                track
            })
            .collect();
        tracks[0].duration_seconds = Some(5.0);
        store
            .replace_server_library_catalog("jellyfin", "account", "r1", &tracks)
            .unwrap();
        let titles = |descending| {
            page(&store, SERVER_ONLY, "title", descending)
                .into_iter()
                .map(|track| track.title)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            titles(false),
            ["apple", "eagle", "Éclair", "Same", "Same", "Zebra"]
        );
        assert_eq!(titles(true)[0], "Zebra");
        // Unknown durations come last either way.
        for descending in [false, true] {
            assert_eq!(
                page(&store, SERVER_ONLY, "duration", descending)[0].title,
                "Éclair"
            );
        }
        // Pages join up without repeats, ties included.
        let mut joined = Vec::new();
        for offset in 0..6 {
            let request = GuestQuery {
                sort: Some("title".into()),
                limit: 1,
                offset,
                ..Default::default()
            };
            let (rows, total) = store.guest_tracks_page(SERVER_ONLY, &request).unwrap();
            assert_eq!(total, 6);
            joined.push(rows[0].id.clone());
        }
        joined.sort();
        joined.dedup();
        assert_eq!(joined.len(), 6);
        let past = GuestQuery {
            limit: 1,
            offset: 50,
            ..Default::default()
        };
        assert_eq!(store.guest_tracks_page(SERVER_ONLY, &past).unwrap().1, 6);
        assert_eq!(
            store
                .guest_entities(SERVER_ONLY, "album", &past, None, None)
                .unwrap()
                .total,
            1
        );
        let search = GuestQuery {
            query: Some("eclair".into()),
            limit: 10,
            ..Default::default()
        };
        assert_eq!(store.guest_tracks_page(SERVER_ONLY, &search).unwrap().1, 1);
        for sort in ["plays", "dateAdded", "bpm", "lastPlayed", "x"] {
            let request = GuestQuery {
                sort: Some(sort.into()),
                limit: 1,
                ..Default::default()
            };
            assert!(store.guest_tracks_page(SERVER_ONLY, &request).is_err());
            assert!(store
                .guest_entities(SERVER_ONLY, "album", &request, None, None)
                .is_err());
        }
        let local = GuestQuery {
            provider: Some("local".into()),
            limit: 1,
            ..Default::default()
        };
        assert!(store.guest_tracks_page(SERVER_ONLY, &local).is_err());
        assert!(store
            .guest_entities(SERVER_ONLY, "genre", &local, None, None)
            .is_err());
    }

    /// `cargo test ... guest_entity_timing -- --ignored --nocapture`
    #[test]
    #[ignore = "timing on 20,000 tracks"]
    fn guest_entity_timing() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(dir.path());
        let tracks: Vec<Track> = (0..20_000)
            .map(|index| {
                track(
                    "jellyfin",
                    &format!("account.{index}"),
                    &format!("Song {index}"),
                    &format!("Artist {}", index % 800),
                    &format!("Album {}", index % 1700),
                )
            })
            .collect();
        store
            .replace_server_library_catalog("jellyfin", "account", "r1", &tracks)
            .unwrap();
        let request = GuestQuery {
            limit: 100,
            ..Default::default()
        };
        for round in 0..2 {
            let start = std::time::Instant::now();
            store.guest_tracks_page(SERVER_ONLY, &request).unwrap();
            println!("round {round} tracks, list order: {:?}", start.elapsed());
            let sorted = GuestQuery {
                sort: Some("title".into()),
                ..request.clone()
            };
            let start = std::time::Instant::now();
            store.guest_tracks_page(SERVER_ONLY, &sorted).unwrap();
            println!("round {round} tracks, by title: {:?}", start.elapsed());
            for kind in ["album", "artist"] {
                let start = std::time::Instant::now();
                let page = store
                    .guest_entities(SERVER_ONLY, kind, &request, None, None)
                    .unwrap();
                println!(
                    "round {round} {kind}s ({}): {:?}",
                    page.total,
                    start.elapsed()
                );
                let start = std::time::Instant::now();
                store
                    .guest_entity_tracks(SERVER_ONLY, &page.items[0].id, &request)
                    .unwrap();
                println!("round {round} one {kind}: {:?}", start.elapsed());
            }
        }
    }
}
