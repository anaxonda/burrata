//! Durable library saves and a rebuildable projection of saved track membership.
//! Triggers invalidate the projection for every writer, including restore/import.
use super::play_stats::{self, is_listening_sort};
use super::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

type Present = std::sync::Arc<std::collections::HashSet<String>>;
pub(super) type PresenceSlot =
    std::sync::Arc<Mutex<Option<(std::time::Instant, (i64, i64), Present)>>>;

const LIBRARY_PROJECTION_REVISION: i64 = 10;
const ARTIST_COMBINATION_PREFIX: &str = "artist:combination:";
const ALBUM_COVER_PREFIX: &str = "album:cover:";

#[derive(Eq, Hash, PartialEq)]
enum AlbumEvidence {
    Page(String),
    Cover(String),
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ArtistGrouping {
    #[default]
    Individual,
    Credited,
}

/// User-supplied navigation credits. Kept separate from provider recording evidence.
#[derive(Deserialize, Serialize)]
pub struct LibraryArtistCredit {
    pub name: String,
    pub role: String,
}

pub const LIBRARY_ARTIST_CREDITS: &str = "libraryArtistCredits";

pub fn normalize_library_artist_credits(
    mut credits: Vec<LibraryArtistCredit>,
) -> Result<Vec<LibraryArtistCredit>> {
    if credits.len() > 32 {
        return Err("A track can have up to 32 artist credits".into());
    }
    for credit in &mut credits {
        credit.name = credit.name.trim().to_owned();
        credit.role = credit.role.trim().to_owned();
        if credit.name.is_empty()
            || credit.name.len() > 512
            || credit.role.is_empty()
            || credit.role.len() > 128
            || credit
                .name
                .chars()
                .chain(credit.role.chars())
                .any(char::is_control)
        {
            return Err("Each credit must have a valid artist name and role".into());
        }
    }
    Ok(credits)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryEntity {
    #[serde(default)]
    pub id: String,
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub artist: String,
    pub provider: Option<String>,
    pub provider_id: Option<String>,
    pub source_url: Option<String>,
    pub artwork_url: Option<String>,
    pub release_date: Option<String>,
    pub total_tracks: Option<usize>,
    #[serde(default)]
    pub explicitly_saved: bool,
    #[serde(default)]
    pub track_count: usize,
    #[serde(default)]
    pub album_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub saved_track_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryAlbumTarget {
    pub entity: LibraryEntity,
    pub family_listing_id: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryEntityPage {
    pub items: Vec<LibraryEntity>,
    pub total: usize,
    /// Artists per country under the other filters, when the caller asked; "" is unknown.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub countries: Vec<LibraryCountry>,
}

#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct LibraryCountry {
    pub code: String,
    pub count: usize,
}

#[derive(Serialize)]
pub struct LibraryTrackPage {
    pub tracks: Vec<Track>,
    pub total: usize,
    #[serde(rename = "snapshotId", skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
}

const LIBRARY_INIT_SQL: &str = "        CREATE TABLE IF NOT EXISTS library_entity_saves(id TEXT PRIMARY KEY,kind TEXT NOT NULL CHECK(kind IN ('artist','album')),payload TEXT NOT NULL,explicit_saved INTEGER NOT NULL DEFAULT 1 CHECK(explicit_saved IN (0,1)));
        CREATE TABLE IF NOT EXISTS library_entities(id TEXT PRIMARY KEY,kind TEXT NOT NULL,payload TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS library_entity_tracks(entity_id TEXT NOT NULL REFERENCES library_entities(id) ON DELETE CASCADE,listing_id TEXT NOT NULL REFERENCES catalog_listings(id) ON DELETE CASCADE,position INTEGER NOT NULL,PRIMARY KEY(entity_id,position,listing_id));
        CREATE INDEX IF NOT EXISTS library_entity_tracks_listing ON library_entity_tracks(listing_id,entity_id);
        CREATE TABLE IF NOT EXISTS library_artist_albums(artist_id TEXT NOT NULL REFERENCES library_entities(id) ON DELETE CASCADE,album_id TEXT NOT NULL REFERENCES library_entities(id) ON DELETE CASCADE,PRIMARY KEY(artist_id,album_id));
        CREATE INDEX IF NOT EXISTS library_artist_albums_album ON library_artist_albums(album_id,artist_id);
        CREATE TABLE IF NOT EXISTS library_entity_state(id INTEGER PRIMARY KEY CHECK(id=1),dirty INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS library_entity_aliases(id TEXT PRIMARY KEY,kind TEXT NOT NULL,left_ref TEXT NOT NULL,right_ref TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS library_album_reconciliation(local_ref TEXT PRIMARY KEY,catalog_ref TEXT NOT NULL,state TEXT NOT NULL,payload TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS library_local_album_tracks(album_id TEXT NOT NULL REFERENCES library_entities(id) ON DELETE CASCADE,position INTEGER NOT NULL,catalog_listing_id TEXT NOT NULL REFERENCES catalog_listings(id) ON DELETE CASCADE,local_listing_id TEXT NOT NULL REFERENCES catalog_listings(id) ON DELETE CASCADE,asset_id TEXT NOT NULL REFERENCES local_assets(id) ON DELETE CASCADE,file_hash TEXT NOT NULL,PRIMARY KEY(album_id,position,asset_id));
        CREATE INDEX IF NOT EXISTS library_local_album_catalog ON library_local_album_tracks(catalog_listing_id,album_id);
        CREATE INDEX IF NOT EXISTS library_local_album_listing ON library_local_album_tracks(local_listing_id);
        CREATE INDEX IF NOT EXISTS library_local_album_asset ON library_local_album_tracks(asset_id);
        INSERT OR IGNORE INTO library_entity_state VALUES(1,1);
        CREATE TABLE IF NOT EXISTS library_entity_projection_revision(id INTEGER PRIMARY KEY CHECK(id=1),revision INTEGER NOT NULL);
        INSERT OR IGNORE INTO library_entity_projection_revision VALUES(1,0);
        CREATE TRIGGER IF NOT EXISTS library_entities_listing_insert AFTER INSERT ON catalog_listings WHEN NEW.in_library=1 BEGIN UPDATE library_entity_state SET dirty=1; END;
        DROP TRIGGER IF EXISTS library_entities_listing_update;
        CREATE TRIGGER library_entities_listing_update AFTER UPDATE OF metadata,in_library,recording_id ON catalog_listings
          WHEN (NEW.in_library=1 OR OLD.in_library=1)
            AND (NEW.metadata IS NOT OLD.metadata OR NEW.in_library IS NOT OLD.in_library OR NEW.recording_id IS NOT OLD.recording_id)
          BEGIN UPDATE library_entity_state SET dirty=1; END;
        CREATE TRIGGER IF NOT EXISTS library_entities_listing_delete AFTER DELETE ON catalog_listings WHEN OLD.in_library=1 BEGIN UPDATE library_entity_state SET dirty=1; END;
        CREATE TRIGGER IF NOT EXISTS library_entities_recording_update AFTER UPDATE OF manual_metadata ON recordings BEGIN UPDATE library_entity_state SET dirty=1; END;
        CREATE TRIGGER IF NOT EXISTS library_entities_save_insert AFTER INSERT ON library_entity_saves BEGIN UPDATE library_entity_state SET dirty=1; END;
        CREATE TRIGGER IF NOT EXISTS library_entities_save_delete AFTER DELETE ON library_entity_saves BEGIN UPDATE library_entity_state SET dirty=1; END;
        CREATE TRIGGER IF NOT EXISTS library_entities_save_update AFTER UPDATE ON library_entity_saves BEGIN UPDATE library_entity_state SET dirty=1; END;
        CREATE TRIGGER IF NOT EXISTS library_entities_asset_insert AFTER INSERT ON local_assets BEGIN UPDATE library_entity_state SET dirty=1; END;
        DROP TRIGGER IF EXISTS library_entities_asset_update;
        CREATE TRIGGER library_entities_asset_update AFTER UPDATE ON local_assets
          WHEN NEW.id IS NOT OLD.id OR NEW.recording_id IS NOT OLD.recording_id OR NEW.path IS NOT OLD.path OR NEW.hash IS NOT OLD.hash
            OR (NEW.payload IS NOT OLD.payload AND CASE WHEN json_valid(NEW.payload) AND json_valid(OLD.payload)
              THEN json_remove(NEW.payload,'$.sampleRate','$.channels','$.bitDepth','$.sizeBytes','$.bitrateOrigin','$.sourceBitrate','$.sourceCodec','$.processing','$.track.provenance.localAudioFactsHash','$.track.provenance.directoryBrowserFingerprint') IS NOT json_remove(OLD.payload,'$.sampleRate','$.channels','$.bitDepth','$.sizeBytes','$.bitrateOrigin','$.sourceBitrate','$.sourceCodec','$.processing','$.track.provenance.localAudioFactsHash','$.track.provenance.directoryBrowserFingerprint')
              ELSE 1 END)
          BEGIN UPDATE library_entity_state SET dirty=1; END;
        CREATE TRIGGER IF NOT EXISTS library_entities_asset_delete AFTER DELETE ON local_assets BEGIN UPDATE library_entity_state SET dirty=1; END;
        DROP TRIGGER IF EXISTS library_entities_autotag_update;
        CREATE TRIGGER library_entities_autotag_update AFTER UPDATE ON asset_autotags
          WHEN NEW.status IS NOT OLD.status OR NEW.payload IS NOT OLD.payload
          BEGIN UPDATE library_entity_state SET dirty=1; END;
        CREATE TRIGGER IF NOT EXISTS library_entities_alias_insert AFTER INSERT ON library_entity_aliases BEGIN UPDATE library_entity_state SET dirty=1; END;
        CREATE TRIGGER IF NOT EXISTS library_entities_mapping_insert AFTER INSERT ON artist_mappings BEGIN UPDATE library_entity_state SET dirty=1; END;
        CREATE TRIGGER IF NOT EXISTS library_entities_mapping_update AFTER UPDATE ON artist_mappings BEGIN UPDATE library_entity_state SET dirty=1; END;
        CREATE TRIGGER IF NOT EXISTS library_entities_reconcile_insert AFTER INSERT ON library_album_reconciliation BEGIN UPDATE library_entity_state SET dirty=1; END;
        CREATE TRIGGER IF NOT EXISTS library_entities_reconcile_update AFTER UPDATE ON library_album_reconciliation BEGIN UPDATE library_entity_state SET dirty=1; END;
        CREATE TRIGGER IF NOT EXISTS library_entities_reconcile_delete AFTER DELETE ON library_album_reconciliation BEGIN UPDATE library_entity_state SET dirty=1; END;
";
#[path = "storage_artist_places.rs"]
mod artist_places;

pub(super) const LIBRARY_INIT_MARKER: &str = "schema.libraryInit.hash";

#[cfg(test)]
thread_local! {
    pub(super) static INIT_WRITES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Fingerprint of the installed objects this module creates (names parsed from
/// `LIBRARY_INIT_SQL`), so edited, missing or extra definitions change it. Objects
/// created by other modules are deliberately excluded.
fn library_objects_fingerprint(conn: &Connection) -> Result<String> {
    let mut names: Vec<&str> = LIBRARY_INIT_SQL
        .split("CREATE ")
        .skip(1)
        .filter_map(|part| {
            let mut words = part.split_whitespace();
            let kind = words.next()?;
            if !matches!(kind, "TABLE" | "INDEX" | "TRIGGER") {
                return None;
            }
            let mut word = words.next()?;
            if word == "IF" {
                words.next()?;
                words.next()?;
                word = words.next()?;
            }
            Some(word.split('(').next().unwrap_or(word))
        })
        .collect();
    names.sort_unstable();
    let mut statement = conn
        .prepare("SELECT sql FROM sqlite_master WHERE name=?1")
        .map_err(err)?;
    let mut text = String::new();
    for name in names {
        let sql: Option<String> = statement
            .query_row([name], |row| row.get(0))
            .optional()
            .map_err(err)?;
        text.push_str(name);
        text.push('\0');
        text.push_str(sql.as_deref().unwrap_or("<missing>"));
        text.push('\0');
    }
    Ok(format!("{:016x}", fnv1a_64(&text)))
}

pub(super) fn initialize(conn: &Connection) -> Result<()> {
    // Fast path: the definitions are unchanged (hash), none of the library
    // objects were dropped (count recorded after the last full run), and the
    // projection revision is current. No write transaction is taken.
    let hash = format!("{:016x}", fnv1a_64(LIBRARY_INIT_SQL));
    let stored: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key=?1",
            [LIBRARY_INIT_MARKER],
            |row| row.get(0),
        )
        .optional()
        .map_err(err)?;
    if let Some((stored_hash, stored_objects)) = stored.as_deref().and_then(|v| v.split_once(':')) {
        if stored_hash == hash && stored_objects == library_objects_fingerprint(conn)? {
            let revision: Option<i64> = conn
                .query_row(
                    "SELECT revision FROM library_entity_projection_revision WHERE id=1",
                    [],
                    |row| row.get(0),
                )
                .optional()
                .map_err(err)?;
            if revision == Some(LIBRARY_PROJECTION_REVISION) {
                return Ok(());
            }
        }
    }
    #[cfg(test)]
    INIT_WRITES.with(|c| c.set(c.get() + 1));
    let had_artist_albums:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='library_artist_albums')",[],|row|row.get(0)).map_err(err)?;
    let had_local_bindings:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='library_local_album_tracks')",[],|row|row.get(0)).map_err(err)?;
    conn.execute_batch("BEGIN IMMEDIATE;").map_err(err)?;
    conn.execute_batch(LIBRARY_INIT_SQL).map_err(err)?;
    let projection_revision: i64 = conn
        .query_row(
            "SELECT revision FROM library_entity_projection_revision WHERE id=1",
            [],
            |row| row.get(0),
        )
        .map_err(err)?;
    if !had_artist_albums
        || !had_local_bindings
        || projection_revision != LIBRARY_PROJECTION_REVISION
    {
        conn.execute("UPDATE library_entity_state SET dirty=1", [])
            .map_err(err)?;
    }
    if projection_revision != LIBRARY_PROJECTION_REVISION {
        conn.execute(
            "UPDATE library_entity_projection_revision SET revision=?1 WHERE id=1",
            [LIBRARY_PROJECTION_REVISION],
        )
        .map_err(err)?;
    }
    conn.execute(
        "INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [LIBRARY_INIT_MARKER, &format!("{hash}:{}", library_objects_fingerprint(conn)?)],
    )
    .map_err(err)?;
    conn.execute_batch("COMMIT;").map_err(err)?;
    Ok(())
}

/// Accent-insensitive form of a user-typed filter, matching SQL `search_fold`.
fn search_normalized(value: &str) -> String {
    burrata_core::text_fold::search_fold(&value.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn normalized(value: &str) -> String {
    crate::track_sort_text::lowercase(&value.split_whitespace().collect::<Vec<_>>().join(" "))
}

impl LibraryEntity {
    fn validate(mut self) -> Result<Self> {
        self.name = self.name.trim().to_owned();
        if !matches!(self.kind.as_str(), "artist" | "album")
            || self.name.is_empty()
            || self.name.len() > 4096
        {
            return Err("A library artist or album name is required".into());
        }
        if self.provider.as_deref().is_some_and(|v| !v.is_empty())
            && self.provider_id.as_deref().is_some_and(|v| !v.is_empty())
        {
            self.id = format!(
                "{}:ref:{}:{}",
                self.kind,
                self.provider.as_deref().unwrap(),
                self.provider_id.as_deref().unwrap()
            );
        } else {
            self.provider = None;
            self.provider_id = None;
            self.id = format!(
                "{}:metadata:{}",
                self.kind,
                if self.kind == "artist" {
                    json!([normalized(&self.name)]).to_string()
                } else {
                    json!([
                        normalized(&self.artist),
                        normalized(&self.name),
                        self.release_date.as_deref().unwrap_or("")
                    ])
                    .to_string()
                }
            );
        }
        self.aliases.clear();
        self.explicitly_saved = false;
        self.track_count = 0;
        self.album_count = 0;
        Ok(self)
    }
}

fn entity(
    kind: &str,
    name: &str,
    track: &Track,
    provider: Option<&str>,
    id: Option<&str>,
) -> LibraryEntity {
    LibraryEntity {
        id: String::new(),
        kind: kind.into(),
        name: name.into(),
        artist: track
            .album_artist
            .clone()
            .unwrap_or_else(|| track.artist.clone()),
        provider: provider.map(str::to_owned),
        provider_id: id.map(str::to_owned),
        source_url: None,
        artwork_url: if kind == "album" {
            track.artwork_url.clone()
        } else {
            None
        },
        release_date: if kind == "album" {
            track.release_date.clone()
        } else {
            None
        },
        total_tracks: if kind == "album" {
            track.track_total.map(|v| v as usize)
        } else {
            None
        },
        explicitly_saved: false,
        track_count: 0,
        album_count: 0,
        saved_track_ids: Vec::new(),
        aliases: Vec::new(),
    }
}

fn explicit_album_artist(track: &Track) -> Option<String> {
    track
        .album_artist
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .or_else(|| {
            string_at(
                &track.provenance,
                &[
                    "/recordingContext/albumArtist",
                    "/remoteCatalog/albumArtist",
                    "/catalog/albumArtist",
                    "/libraryAlbum/artist",
                ],
            )
        })
        .map(|name| name.trim().to_owned())
}

fn trimmed_feature_album_artist(track: &Track) -> Option<String> {
    let title = track.title.as_str();
    let feature = ["featuring ", "feat. ", "feat ", "ft. ", "ft "]
        .iter()
        .filter_map(|marker| {
            title.char_indices().find_map(|(offset, _)| {
                let marker_end = offset.checked_add(marker.len())?;
                title
                    .get(offset..marker_end)
                    .filter(|text| text.eq_ignore_ascii_case(marker))
                    .map(|_| {
                        title
                            .get(marker_end..)
                            .unwrap_or_default()
                            .split(')')
                            .next()
                            .unwrap_or_default()
                            .trim()
                    })
            })
        })
        .find(|name| !name.is_empty());
    let feature = feature?;
    for separator in [", ", " & ", " and "] {
        let suffix = format!("{separator}{feature}");
        if let Some((offset, _)) = track.artist.char_indices().rev().find(|(offset, _)| {
            track
                .artist
                .get(*offset..)
                .is_some_and(|text| text.eq_ignore_ascii_case(&suffix))
        }) {
            let base = track.artist.get(..offset)?.trim_end();
            if !base.is_empty() {
                return Some(base.to_owned());
            }
        }
    }
    None
}

fn inferred_album_artist(track: &Track) -> String {
    explicit_album_artist(track)
        .or_else(|| trimmed_feature_album_artist(track))
        .unwrap_or_else(|| track.artist.trim().to_owned())
}

fn provider_album_id(track: &Track) -> Option<&str> {
    string_at(
        &track.provenance,
        &[
            "/libraryAlbum/id",
            "/recordingContext/albumId",
            "/albumId",
            "/remoteCatalog/albumId",
            "/catalog/albumId",
            "/catalog/release/id",
            "/releaseId",
        ],
    )
    .or_else(|| {
        (track.provider == "youtube")
            .then(|| string_at(&track.provenance, &["/albumBrowseId"]))
            .flatten()
            .filter(|id| {
                id.starts_with("MPREb_")
                    && id.len() <= 128
                    && id
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            })
    })
}

fn album_provider(track: &Track) -> Option<&str> {
    string_at(
        &track.provenance,
        &[
            "/libraryAlbum/provider",
            "/catalog/release/provider",
            "/catalogProvider",
        ],
    )
    .or_else(|| {
        (!matches!(track.provider.as_str(), "" | "local" | "catalog"))
            .then_some(track.provider.as_str())
    })
}

fn spotify_album_artwork(artwork: &str) -> bool {
    artwork
        .strip_prefix("https://i.scdn.co/image/")
        .is_some_and(|image| {
            image.len() == 40
                && image.starts_with("ab67616d")
                && image.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
}

/// Group tracks by a source album page or matching artwork with corroborating
/// edition evidence. Conflicting editions and providers stay separate.
/// The stored country of the artist `e`: its MusicBrainz identity (own, a manual link or a verified
/// mapping) looked up in the cached profile. Never fetches; name-only artists stay unknown.
const ARTIST_COUNTRY: &str = "COALESCE((SELECT upper(json_extract(p.payload,'$.country')) FROM provider_cache p
    WHERE p.namespace='artists.profile.musicbrainz' AND p.key=CASE WHEN json_extract(e.payload,'$.provider')='musicbrainz'
        THEN json_extract(e.payload,'$.providerId')
        ELSE COALESCE(
            (SELECT k.target_id FROM artist_manual_links k WHERE k.source_provider=json_extract(e.payload,'$.provider')
                AND k.source_id=json_extract(e.payload,'$.providerId') AND k.target_provider='musicbrainz' LIMIT 1),
            (SELECT substr(m.artist_id,13) FROM artist_mappings m WHERE m.provider=json_extract(e.payload,'$.provider')
                AND m.provider_artist_id=json_extract(e.payload,'$.providerId') AND m.artist_id GLOB 'musicbrainz:*'))
        END AND json_valid(p.payload)),'')";

fn group_album_editions(grouped: &mut [(Track, Vec<LibraryEntity>)]) {
    use sha2::Digest;
    let mut editions: HashMap<(String, String, AlbumEvidence), Vec<usize>> = HashMap::new();
    for (index, (track, entries)) in grouped.iter().enumerate() {
        let Some(provider) = album_provider(track) else {
            continue;
        };
        let Some(album) = entries.iter().find(|entry| entry.kind == "album") else {
            continue;
        };
        let page = (provider == "bandcamp")
            .then(|| {
                string_at(
                    &track.provenance,
                    &["/importMetadata/albumUrl", "/sourceUrl"],
                )
                .and_then(|url| burrata_core::bandcamp_url::validate_bandcamp_album_url(url).ok())
            })
            .flatten();
        let Some(evidence) = page.map(AlbumEvidence::Page).or_else(|| {
            usable_family_artwork(track).map(|url| AlbumEvidence::Cover(url.to_owned()))
        }) else {
            continue;
        };
        editions
            .entry((provider.to_owned(), normalized(&album.name), evidence))
            .or_default()
            .push(index);
    }
    for ((provider, title, evidence), indices) in editions {
        if indices.len() < 2 && matches!(evidence, AlbumEvidence::Cover(_)) {
            continue;
        }
        let mut known_album = None::<&LibraryEntity>;
        let mut release_date = None::<&str>;
        let mut album_artist = None::<String>;
        let mut catalog_number = None::<&str>;
        let mut label = None::<String>;
        let mut number_agreement = 0;
        let mut has_legacy = false;
        let compatible = indices.iter().all(|index| {
            let (track, entries) = &grouped[*index];
            let Some(album) = entries.iter().find(|entry| entry.kind == "album") else {
                return false;
            };
            if album.provider_id.is_some() {
                if known_album.is_some_and(|known| known.id != album.id) {
                    return false;
                }
                known_album = Some(album);
            } else {
                has_legacy = true;
            }
            if let Some(date) = track
                .release_date
                .as_deref()
                .filter(|date| !date.trim().is_empty())
            {
                if release_date.is_some_and(|known| known != date) {
                    return false;
                }
                release_date = Some(date);
            }
            if let Some(artist) = explicit_album_artist(track) {
                if album_artist
                    .as_ref()
                    .is_some_and(|known| normalized(known) != normalized(&artist))
                {
                    return false;
                }
                album_artist = Some(artist);
            }
            if let Some(number) = track
                .catalog_number
                .as_deref()
                .map(str::trim)
                .filter(|number| !number.is_empty())
            {
                if catalog_number.is_some_and(|known| !known.eq_ignore_ascii_case(number)) {
                    return false;
                }
                catalog_number = Some(number);
                number_agreement += 1;
            }
            if let Some(publisher) = track
                .label
                .as_deref()
                .map(normalized)
                .filter(|publisher| !publisher.is_empty())
            {
                if label.as_ref().is_some_and(|known| known != &publisher) {
                    return false;
                }
                label = Some(publisher);
            }
            true
        });
        if !compatible || !has_legacy {
            continue;
        }
        let common_artist = common_album_artist(indices.iter().map(|index| &grouped[*index].0));
        let corroborated = match &evidence {
            AlbumEvidence::Page(_) => true,
            AlbumEvidence::Cover(image) => provider == "spotify" && spotify_album_artwork(image),
        } || (known_album.is_some() && !common_artist.is_empty())
            || album_artist.as_ref().is_some_and(|artist| {
                !common_artist.is_empty() && normalized(artist) == normalized(&common_artist)
            })
            || (number_agreement == indices.len() && label.is_some());
        // Channel artwork or an image reused across editions is insufficient
        // without the corroborating release facts above.
        if !corroborated {
            continue;
        }
        let first = &grouped[indices[0]];
        let Some(mut album) = known_album
            .or_else(|| first.1.iter().find(|entry| entry.kind == "album"))
            .cloned()
        else {
            continue;
        };
        if known_album.is_none() {
            let (prefix, location) = match &evidence {
                AlbumEvidence::Page(url) => ("album:page:", url),
                AlbumEvidence::Cover(image) => (ALBUM_COVER_PREFIX, image),
            };
            let key = json!([title, location]).to_string();
            album.id = format!("{prefix}{provider}:{:x}", sha2::Sha256::digest(key));
            album.provider = Some(provider);
        }
        if let AlbumEvidence::Page(url) = evidence {
            album.source_url = Some(url);
        }
        album.artist = album_artist.unwrap_or(common_artist);
        album.release_date = release_date.map(str::to_owned);
        // A cover-based group does not prove a complete ordered tracklist.
        // An explicitly saved album still retains its authoritative total.
        album.total_tracks = None;
        for index in indices {
            if let Some(entry) = grouped[index]
                .1
                .iter_mut()
                .find(|entry| entry.kind == "album")
            {
                *entry = album.clone();
            }
        }
    }
}

fn common_album_artist<'a>(mut tracks: impl Iterator<Item = &'a Track>) -> String {
    let Some(first) = tracks.next() else {
        return String::new();
    };
    let mut shared = inferred_album_artist(first);
    for track in tracks {
        let artist = normalized(&inferred_album_artist(track));
        loop {
            let expected = normalized(&shared);
            if artist == expected || artist.starts_with(&format!("{expected}, ")) {
                break;
            }
            let Some((prefix, _)) = shared.rsplit_once(", ") else {
                return String::new();
            };
            shared.truncate(prefix.len());
        }
    }
    shared
}

fn usable_family_artwork(track: &Track) -> Option<&str> {
    track.artwork_url.as_deref().filter(|url| {
        let lower = url.to_ascii_lowercase();
        (lower.starts_with("https://") || lower.starts_with("http://"))
            && !lower.contains("placeholder")
            && !lower.contains("default-artwork")
            && !lower.contains("no-artwork")
    })
}

fn base_artist_refs(track: &Track) -> std::collections::BTreeSet<String> {
    let album_artist = normalized(&inferred_album_artist(track));
    [
        track.provenance.pointer("/catalog/artists"),
        track.provenance.pointer("/remoteCatalog/artistRefs"),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_array)
    .flatten()
    .filter_map(|credit| {
        let name = string_at(credit, &["/name"])?;
        let normalized_name = normalized(name);
        if normalized_name.is_empty() || !album_artist.contains(&normalized_name) {
            return None;
        }
        let provider = string_at(credit, &["/provider"])?;
        let id = string_at(credit, &["/id"])?;
        Some(format!("{}:{}", normalized(provider), id))
    })
    .collect()
}

fn compatible_album_family_track(seed: &Track, candidate: &Track) -> bool {
    let Some(seed_artwork) = usable_family_artwork(seed) else {
        return false;
    };
    let Some(candidate_artwork) = usable_family_artwork(candidate) else {
        return false;
    };
    if seed.provider.is_empty()
        || !seed.provider.eq_ignore_ascii_case(&candidate.provider)
        || !normalized(seed.album.as_deref().unwrap_or_default())
            .eq(&normalized(candidate.album.as_deref().unwrap_or_default()))
        || seed_artwork != candidate_artwork
        || !normalized(&inferred_album_artist(seed))
            .eq(&normalized(&inferred_album_artist(candidate)))
    {
        return false;
    }
    match (provider_album_id(seed), provider_album_id(candidate)) {
        (Some(left), Some(right)) if left != right => return false,
        (Some(_), None) | (None, Some(_)) => return false,
        _ => {}
    }
    let left = base_artist_refs(seed);
    let right = base_artist_refs(candidate);
    left.is_empty() || right.is_empty() || !left.is_disjoint(&right)
}

fn album_family_has_supporting_identity(track: &Track) -> bool {
    provider_album_id(track).is_some()
        || explicit_album_artist(track).is_some()
        || trimmed_feature_album_artist(track).is_some()
        || !base_artist_refs(track).is_empty()
}

fn album_family_listing_ids(
    hooks: &dyn crate::hooks::StoreHooks,
    conn: &Connection,
    listing_id: &str,
) -> Result<Vec<String>> {
    let seed_raw: Option<String> = conn
        .query_row(
            "SELECT metadata FROM catalog_listings WHERE id=?1 AND id=recording_id AND in_library=1",
            [listing_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(err)?;
    let Some(seed_raw) = seed_raw else {
        return Ok(Vec::new());
    };
    let seed = hydrate(hooks, conn, decode::<Track>(seed_raw)?)?;
    let Some(artwork) = usable_family_artwork(&seed) else {
        return Ok(vec![seed.id]);
    };
    if seed.provider.is_empty() || seed.album.as_deref().is_none_or(str::is_empty) {
        return Ok(vec![seed.id]);
    }
    let mut stmt = conn.prepare(
        "SELECT id,metadata FROM catalog_listings WHERE id=recording_id AND in_library=1 AND unicode_lower(trim(json_extract(metadata,'$.provider')))=unicode_lower(?1) AND unicode_lower(trim(json_extract(metadata,'$.album')))=unicode_lower(trim(?2)) AND json_extract(metadata,'$.artworkUrl')=?3 ORDER BY id LIMIT 10001",
    ).map_err(err)?;
    let rows = stmt
        .query_map(
            rusqlite::params![seed.provider, seed.album, artwork],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .map_err(err)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(err)?;
    if rows.len() > 10_000 {
        return Err("Saved album family candidates exceed the bounded lookup limit".into());
    }
    let candidate_ids = rows.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>();
    let candidate_tracks = hydrate_page_tracks(
        hooks,
        conn,
        rows.into_iter()
            .map(|(_, raw)| decode::<Track>(raw))
            .collect::<Result<Vec<_>>>()?,
    )?;
    let matched_tracks = candidate_tracks
        .into_iter()
        .zip(candidate_ids)
        .filter(|(track, _)| compatible_album_family_track(&seed, track))
        .collect::<Vec<_>>();
    let family_supported = matched_tracks
        .iter()
        .any(|(track, _)| album_family_has_supporting_identity(track));
    let mut matches = matched_tracks
        .into_iter()
        .map(|(_, listing)| listing)
        .collect::<Vec<_>>();
    if !family_supported || matches.len() < 2 {
        return Ok(vec![seed.id]);
    }
    matches.sort();
    Ok(matches)
}

fn string_at<'a>(value: &'a Value, paths: &[&str]) -> Option<&'a str> {
    paths.iter().find_map(|path| {
        value
            .pointer(path)
            .and_then(Value::as_str)
            .filter(|v| !v.trim().is_empty())
    })
}

fn has_artist_identity_evidence(provenance: &Value) -> bool {
    string_at(
        provenance,
        &[
            "/catalog/artist/id",
            "/artist/id",
            "/artistId",
            "/embeddedIdentifiers/musicbrainzArtistId",
        ],
    )
    .is_some()
}

fn artist_credit_identity<'a>(
    provider: Option<&'a str>,
    id: Option<&'a str>,
) -> (Option<&'a str>, Option<&'a str>) {
    if provider.is_some_and(|value| value.eq_ignore_ascii_case("discogs"))
        && id.is_some_and(|value| value.trim() == "0")
    {
        // Discogs uses 0 as a placeholder for contributor credits without a
        // real artist identity. Keep the credited name, but don't let it
        // create a provider reference that can merge unrelated artists.
        (None, None)
    } else {
        (provider, id)
    }
}

/// Weak title and filename guesses are useful for playback search, but should
/// not create permanent artist rows in the Library projection.
fn artist_fallback_is_trustworthy(track: &Track) -> bool {
    let provenance = &track.provenance;
    if provenance.pointer("/manualFields/artist") == Some(&json!(true)) {
        return true;
    }
    let youtube = track.provider == "youtube" || provenance["captureProvider"] == "youtube";
    let uploader = string_at(
        provenance,
        &[
            "/importMetadata/channelName",
            "/remoteCatalog/channelName",
            "/channelName",
        ],
    )
    .or_else(|| {
        provenance["rawCaptures"].as_array().and_then(|rows| {
            rows.iter()
                .find_map(|row| row["metadata"]["channelName"].as_str())
        })
    });
    if youtube
        && (provenance["artistSource"] == "uploader"
            || uploader.is_some_and(|name| name.trim() == track.artist.trim()))
    {
        return false;
    }
    if has_artist_identity_evidence(provenance) {
        return true;
    }

    let artist_source = string_at(provenance, &["/artistSource"]);
    if artist_source == Some("inferred_from_title") {
        return false;
    }

    // Soulseek's parsed filename is useful search metadata, but its artist
    // segment is an unverified peer claim. Keep the stored track and raw
    // candidate metadata intact; only omit this fallback from the artist
    // Library projection unless the early manual/catalog identity checks
    // above found stronger evidence. Structured credits are projected before
    // this fallback and therefore remain eligible on their own evidence.
    let unverified_peer_filename = artist_source == Some("filename")
        && string_at(provenance, &["/identity"]) == Some("unverified peer filename")
        && (track.provider.eq_ignore_ascii_case("slskd")
            || string_at(provenance, &["/sourceProvider"]) == Some("slskd")
            || string_at(provenance, &["/audioCandidate/provider"]) == Some("slskd"));
    if unverified_peer_filename {
        return false;
    }

    // Audio search candidates often contain a complete video title parsed as
    // an artist. Keep their track metadata, but don't project that guess as an
    // artist identity until explicit credits or user/catalog evidence exists.
    if string_at(provenance, &["/sourceKind"]) == Some("audioSearch")
        && string_at(provenance, &["/identity"])
            .is_some_and(|identity| identity.starts_with("unverified"))
    {
        return false;
    }

    // A bare track index from a peer filename is a common parser miss. The
    // provenance check keeps actual numeric stage names from being removed
    // when supplied by a catalog, embedded artist ID, or the user.
    let filename_number = artist_source == Some("filename")
        && track.artist.trim().chars().all(|ch| ch.is_ascii_digit());
    !filename_number
}

/// Only catalog services may publish an edge, after checking an exact public
/// URL relation. Display names are never identity evidence.
impl Store {
    pub fn update_library_artist_credits(
        &self,
        listing_id: &str,
        credits: Vec<LibraryArtistCredit>,
    ) -> Result<Track> {
        let credits = normalize_library_artist_credits(credits)?;

        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        let (raw, recording_id, prior): (String, String, String) = tx
            .query_row(
                "SELECT l.metadata,l.recording_id,r.manual_metadata
                 FROM catalog_listings l JOIN recordings r ON r.id=l.recording_id
                 WHERE l.id=?1 AND l.in_library=1",
                [listing_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(err)?
            .ok_or("Artist credits can only be edited on a saved Library track")?;
        let mut manual: Value = decode(prior)?;
        if !manual.is_object() {
            manual = json!({});
        }
        if credits.is_empty() {
            manual
                .as_object_mut()
                .unwrap()
                .remove(LIBRARY_ARTIST_CREDITS);
        } else {
            manual[LIBRARY_ARTIST_CREDITS] = serde_json::to_value(credits).map_err(err)?;
        }
        tx.execute(
            "UPDATE recordings SET manual_metadata=?1 WHERE id=?2",
            params![encode(&manual)?, recording_id],
        )
        .map_err(err)?;
        let updated = hydrate(self.hooks.as_ref(), &tx, decode(raw)?)?;
        tx.commit().map_err(err)?;
        Ok(updated)
    }

    /// Read saved membership in one bounded batch. Cached catalog rows alone
    /// are not saves. Cross-provider badges require the same album and complete
    /// artist display credit, title/version and duration (including ISRC checks).
    pub fn library_track_membership(&self, tracks: &[Track]) -> Result<Vec<String>> {
        if tracks.len() > 500 {
            return Err("At most 500 tracks can be checked at once".into());
        }
        let conn = self.lock_connection()?;
        let mut exact = conn.prepare("SELECT EXISTS(SELECT 1 FROM catalog_listings l JOIN catalog_listings c ON c.id=l.recording_id WHERE l.id=?1 AND c.in_library=1)").map_err(err)?;
        let mut albums = HashMap::<String, Vec<Track>>::new();
        let mut saved = Vec::new();
        for track in tracks {
            let present: bool = exact
                .query_row([&track.id], |row| row.get(0))
                .map_err(err)?;
            if present {
                saved.push(track.id.clone());
                continue;
            }
            let Some(album) = track
                .album
                .as_deref()
                .filter(|name| !name.trim().is_empty())
            else {
                continue;
            };
            if !albums.contains_key(album) {
                let mut query = conn.prepare("SELECT metadata FROM catalog_listings WHERE id=recording_id AND in_library=1 AND json_extract(metadata,'$.album')=?1 COLLATE NOCASE").map_err(err)?;
                let rows = query
                    .query_map([album], |row| row.get::<_, String>(0))
                    .map_err(err)?;
                let items = rows
                    .map(|row| decode::<Track>(row.map_err(err)?))
                    .collect::<Result<Vec<_>>>()?;
                albums.insert(album.to_owned(), items);
            }
            if albums[album].iter().any(|item| {
                burrata_core::recording_identity::search_fold(&item.artist)
                    == burrata_core::recording_identity::search_fold(&track.artist)
                    && self
                        .hooks
                        .recording_member(track, std::slice::from_ref(item))
            }) {
                saved.push(track.id.clone());
            }
        }
        Ok(saved)
    }

    pub fn link_library_entities(
        &self,
        kind: &str,
        left_provider: &str,
        left_id: &str,
        right_provider: &str,
        right_id: &str,
    ) -> Result<()> {
        if !matches!(kind, "artist" | "album")
            || [left_provider, left_id, right_provider, right_id]
                .iter()
                .any(|v| v.is_empty() || v.len() > 512)
        {
            return Err("Invalid library identity link".into());
        }
        let left = format!("{kind}:ref:{left_provider}:{left_id}");
        let right = format!("{kind}:ref:{right_provider}:{right_id}");
        let conn = self.lock_connection()?;
        conn.execute(
            "INSERT OR IGNORE INTO library_entity_aliases VALUES(?1,?2,?3,?4)",
            params![json!([kind, left, right]).to_string(), kind, left, right],
        )
        .map_err(err)?;
        Ok(())
    }
}

pub(super) fn canonical_refs(
    conn: &Connection,
    kind: &str,
) -> Result<HashMap<String, Vec<String>>> {
    canonical_refs_impl(conn, kind, true)
}
pub(super) fn base_canonical_refs(
    conn: &Connection,
    kind: &str,
) -> Result<HashMap<String, Vec<String>>> {
    canonical_refs_impl(conn, kind, false)
}
fn canonical_refs_impl(
    conn: &Connection,
    kind: &str,
    include_local: bool,
) -> Result<HashMap<String, Vec<String>>> {
    use std::collections::{BTreeSet, VecDeque};
    // Capture verified legacy links durably so backup/cache eviction cannot
    // split an artist already recognized by the Library.
    if kind == "artist" {
        let mappings = conn
            .prepare("SELECT provider,provider_artist_id,artist_id FROM artist_mappings")
            .map_err(err)?
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(err)?;
        for (provider, id, target) in mappings {
            if let Some((other, other_id)) = target.split_once(':') {
                let left = format!("artist:ref:{provider}:{id}");
                let right = format!("artist:ref:{other}:{other_id}");
                conn.execute(
                    "INSERT OR IGNORE INTO library_entity_aliases VALUES(?1,'artist',?2,?3)",
                    params![json!(["artist", left, right]).to_string(), left, right],
                )
                .map_err(err)?;
            }
        }
    }
    let mut graph = HashMap::<String, BTreeSet<String>>::new();
    let mut stmt = conn
        .prepare("SELECT left_ref,right_ref FROM library_entity_aliases WHERE kind=?1")
        .map_err(err)?;
    for row in stmt
        .query_map([kind], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(err)?
    {
        let (left, right) = row.map_err(err)?;
        graph.entry(left.clone()).or_default().insert(right.clone());
        graph.entry(right).or_default().insert(left);
    }
    if kind == "album" && include_local {
        let rows=conn.prepare("SELECT local_ref,catalog_ref,payload FROM library_album_reconciliation WHERE state IN ('auto','confirmed','embedded')").map_err(err)?.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).map_err(err)?.collect::<rusqlite::Result<Vec<_>>>().map_err(err)?;
        for (local, target, payload) in rows {
            graph
                .entry(local.clone())
                .or_default()
                .insert(target.clone());
            graph.entry(target).or_default().insert(local.clone());
            if let Ok(payload) = decode::<Value>(payload) {
                if let Some(embedded) = payload
                    .get("embeddedRef")
                    .and_then(Value::as_str)
                    .filter(|id| id.starts_with("album:ref:musicbrainz:"))
                {
                    graph
                        .entry(local.clone())
                        .or_default()
                        .insert(embedded.to_owned());
                    graph.entry(embedded.to_owned()).or_default().insert(local);
                }
            }
        }
    }
    let mut result = HashMap::new();
    for key in graph.keys() {
        if result.contains_key(key) {
            continue;
        }
        let mut seen = BTreeSet::new();
        let mut pending = VecDeque::from([key.clone()]);
        while let Some(node) = pending.pop_front() {
            if seen.insert(node.clone()) {
                if let Some(neighbors) = graph.get(&node) {
                    pending.extend(neighbors.iter().cloned());
                }
            }
        }
        let mut refs = seen.into_iter().collect::<Vec<_>>();
        refs.sort_by_key(|r| {
            (
                if r.contains(":ref:musicbrainz:") {
                    0
                } else if r.contains(":ref:discogs:") {
                    1
                } else if r.contains(":ref:local:") || r.contains(":metadata:") {
                    99
                } else {
                    2
                },
                r.clone(),
            )
        });
        for node in &refs {
            result.insert(node.clone(), refs.clone());
        }
    }
    Ok(result)
}

fn canonicalize(mut entry: LibraryEntity, refs: &HashMap<String, Vec<String>>) -> LibraryEntity {
    if let Some(aliases) = refs.get(&entry.id) {
        entry.id = aliases[0].clone();
        entry.aliases = aliases.clone();
    }
    entry
}

fn spotify_catalog_artist_credits(track: &Track) -> Option<&Vec<Value>> {
    let catalog = &track.provenance["catalog"];
    let artists = catalog["artists"].as_array()?;
    (track.provider == "spotify"
        && catalog["provider"] == "spotify"
        && catalog["verified"] == true
        && catalog["providerId"].as_str() == Some(track.provider_id.as_str())
        && catalog["artistCount"].as_u64() == Some(artists.len() as u64)
        && burrata_core::recording_identity::declared_credit_names(track).is_some())
    .then_some(artists)
}

fn musicbrainz_catalog_artist_credits(track: &Track) -> Option<Vec<(&str, &str)>> {
    let catalog = &track.provenance["catalog"];
    if track.provider != "musicbrainz"
        || catalog["provider"] != "musicbrainz"
        || catalog["verified"] != true
        || catalog["recordingId"].as_str() != Some(track.provider_id.as_str())
    {
        return None;
    }
    let credited = catalog["artistCredit"].as_array()?;
    let artists = catalog["artists"].as_array()?;
    if credited.len() != artists.len() || !(1..=32).contains(&credited.len()) {
        return None;
    }
    let rows = credited
        .iter()
        .zip(artists)
        .map(|(credit, artist)| {
            let name = credit.as_str()?.trim();
            let id = artist["id"].as_str()?;
            (!name.is_empty()
                && name.len() <= 512
                && artist["provider"] == "musicbrainz"
                && uuid::Uuid::parse_str(id).is_ok())
            .then_some((name, id))
        })
        .collect::<Option<Vec<_>>>()?;
    if artists
        .iter()
        .any(|artist| artist["joinPhrase"].is_string())
    {
        let declared = burrata_core::recording_identity::declared_credit_names(track)?;
        return rows
            .iter()
            .map(|(name, _)| *name)
            .eq(declared.iter().map(String::as_str))
            .then_some(rows);
    }
    let display = rows
        .iter()
        .map(|(name, _)| *name)
        .collect::<Vec<_>>()
        .join(", ");
    (normalized(&display) == normalized(&track.artist)).then_some(rows)
}

fn legacy_spotify_display_credit(track: &Track) -> bool {
    if track.provider != "spotify"
        || !track.artist.contains(',')
        || track.provenance["manualFields"]["artist"] == true
        || track.provenance["manualFields"]["artistCredits"] == true
        || track.provenance[LIBRARY_ARTIST_CREDITS].is_array()
    {
        return false;
    }
    let catalog = &track.provenance["catalog"];
    let remote = &track.provenance["remoteCatalog"];
    let matching_catalog = catalog["provider"] == "spotify"
        && catalog["verified"] == true
        && catalog["providerId"].as_str() == Some(track.provider_id.as_str())
        && remote["artist"].as_str() == Some(track.artist.as_str());
    let matching_capture = track.provenance["browserImport"] == true
        && track.provenance["captureProvider"] == "spotify"
        && track.provenance["rawCaptures"]
            .as_array()
            .is_some_and(|rows| {
                rows.iter().any(|row| {
                    row["artist"].as_str() == Some(track.artist.as_str())
                        && row["sourceUrl"].as_str() == Some(track.source_url.as_str())
                })
            });
    let matching_playlist = track.provenance["remotePlaylist"] == true
        && string_at(&track.provenance, &["/remoteEntryId"]).is_some()
        && burrata_core::spotify_catalog_identity::valid_spotify_id(&track.provider_id)
        && track.source_url == format!("https://open.spotify.com/track/{}", track.provider_id);
    matching_catalog || matching_capture || matching_playlist
}

fn legacy_spotify_artist_names<'a>(
    track: &'a Track,
    known_names: &std::collections::HashSet<String>,
    known_collaborators: &std::collections::HashSet<String>,
    known_combinations: &'a HashMap<String, Option<Vec<String>>>,
) -> Option<Vec<&'a str>> {
    if !legacy_spotify_display_credit(track) || known_names.contains(&normalized(&track.artist)) {
        return None;
    }
    let catalog = &track.provenance["catalog"];
    let remote = &track.provenance["remoteCatalog"];
    let count = catalog["artistCount"]
        .as_u64()
        .or(remote["artistCount"].as_u64());
    let names = track.artist.split(',').map(str::trim).collect::<Vec<_>>();
    if !(2..=32).contains(&names.len()) || names.iter().any(|name| name.is_empty()) {
        return None;
    }
    // The same ordered credit observed in a structured listing also recovers
    // names containing commas. Conflicting structured boundaries stay unresolved.
    if let Some(known) = known_combinations.get(&normalized(&names.join(", "))) {
        let names = known
            .as_ref()?
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        return count
            .is_none_or(|count| count == names.len() as u64)
            .then_some(names);
    }
    // Older Spotify rows may only have the provider's comma-joined display
    // text. Corroborate its boundaries with the provider's count, individual
    // names, or a performer already seen in structured Spotify collaborations.
    // A distinct solo name alone can also be part of a punctuation-bearing act.
    let corroborated = match count {
        Some(count) => count == names.len() as u64,
        None => {
            names
                .iter()
                .all(|name| known_names.contains(&normalized(name)))
                || (names.len() == 2
                    && names.iter().all(|name| !name.contains(" & "))
                    && names
                        .iter()
                        .any(|name| known_collaborators.contains(&normalized(name))))
        }
    };
    corroborated.then_some(names)
}

fn artist_combination(track: &Track, entries: &[LibraryEntity]) -> Option<LibraryEntity> {
    use sha2::Digest;
    let declared = if track.provenance[LIBRARY_ARTIST_CREDITS].is_array() {
        None
    } else {
        track.provenance["artistCredits"]
            .as_array()
            .filter(|credits| !credits.is_empty())
    }
    .map(|credits| {
        credits
            .iter()
            .filter(|credit| {
                credit["role"]
                    .as_str()
                    .is_none_or(burrata_core::recording_identity::is_performer_credit_role)
            })
            .filter_map(|credit| string_at(credit, &["/name", "/artist/name"]))
            .map(normalized)
            .collect::<std::collections::HashSet<_>>()
    });
    let mut ids = std::collections::BTreeSet::new();
    let names = entries
        .iter()
        .filter(|entry| {
            entry.kind == "artist"
                && declared
                    .as_ref()
                    .is_none_or(|names| names.contains(&normalized(&entry.name)))
                && ids.insert(entry.id.as_str())
        })
        .map(|entry| entry.name.as_str())
        .collect::<Vec<_>>();
    if names.len() < 2 {
        return None;
    }
    let name = names.join(", ");
    let mut combination = entity("artist", &name, track, None, None).validate().ok()?;
    combination.artist = name;
    let key = serde_json::to_vec(&ids).ok()?;
    combination.id = format!("{ARTIST_COMBINATION_PREFIX}{:x}", sha2::Sha256::digest(key));
    Some(combination)
}

pub(super) fn track_entities(track: &Track) -> Vec<LibraryEntity> {
    let p = &track.provenance;
    if matches!(track.provider.as_str(), "subsonic" | "jellyfin") {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        let Some((account, _)) = track.provider_id.split_once('.') else {
            return Vec::new();
        };
        let scoped = |id: &str| format!("{account}.{}", URL_SAFE_NO_PAD.encode(id.as_bytes()));
        let artist = string_at(p, &["/serverArtistId", "/subsonicArtistId"])
            .filter(|_| p["manualFields"]["artist"] != true)
            .map(scoped)
            .unwrap_or_else(|| {
                format!(
                    "{account}.metadata.{}",
                    URL_SAFE_NO_PAD.encode(normalized(&track.artist).as_bytes())
                )
            });
        let mut result = Vec::new();
        if let Some(credits) = p[LIBRARY_ARTIST_CREDITS].as_array() {
            result.extend(credits.iter().filter_map(|credit| {
                let name = string_at(credit, &["/name"])?;
                let scoped_name = format!(
                    "{account}.metadata.{}",
                    URL_SAFE_NO_PAD.encode(normalized(name).as_bytes())
                );
                Some(entity(
                    "artist",
                    name,
                    track,
                    Some(&track.provider),
                    Some(&scoped_name),
                ))
            }));
        } else if !track.artist.trim().is_empty() {
            result.push(entity(
                "artist",
                &track.artist,
                track,
                Some(&track.provider),
                Some(&artist),
            ));
        }
        if let (Some(name), Some(id)) = (
            track
                .album
                .as_deref()
                .filter(|name| !name.trim().is_empty()),
            string_at(p, &["/serverAlbumId", "/subsonicAlbumId"]),
        ) {
            result.push(entity(
                "album",
                name,
                track,
                Some(&track.provider),
                Some(&scoped(id)),
            ));
        }
        return result
            .into_iter()
            .filter_map(|entry| entry.validate().ok())
            .collect();
    }
    let mut result = Vec::new();
    let manual_artist = p.pointer("/manualFields/artist") == Some(&json!(true));
    if let Some(credits) = p[LIBRARY_ARTIST_CREDITS].as_array() {
        result.extend(credits.iter().filter_map(|credit| {
            string_at(credit, &["/name"]).map(|name| entity("artist", name, track, None, None))
        }));
    } else if !manual_artist {
        if let Some(credits) = p["artistCredits"]
            .as_array()
            .filter(|credits| !credits.is_empty())
            .or_else(|| spotify_catalog_artist_credits(track))
        {
            for credit in credits {
                if track.provider == "youtube" || p["captureProvider"] == "youtube" {
                    let performer = credit["role"].as_str().map_or(
                        credit["provenance"] == "youtubeMusicStructuredCredits",
                        burrata_core::recording_identity::is_performer_credit_role,
                    );
                    if !performer {
                        continue;
                    }
                }
                let name = string_at(credit, &["/name", "/artist/name"]);
                let provider = string_at(credit, &["/artist/provider", "/provider"])
                    .or_else(|| match track.provider.as_str() {
                        provider @ ("spotify" | "youtube") => Some(provider),
                        _ => None,
                    })
                    .or_else(|| {
                        string_at(p, &["/captureProvider"])
                            .filter(|provider| matches!(*provider, "beatport" | "traxsource"))
                    });
                let id = string_at(credit, &["/artist/id", "/artistId", "/providerId", "/id"]);
                if let Some(name) = name {
                    let (provider, id) = artist_credit_identity(provider, id);
                    result.push(entity("artist", name, track, provider, id));
                }
            }
        } else if let Some(credits) = musicbrainz_catalog_artist_credits(track) {
            result.extend(
                credits
                    .into_iter()
                    .map(|(name, id)| entity("artist", name, track, Some("musicbrainz"), Some(id))),
            );
        }
    }
    if result.is_empty() && !track.artist.trim().is_empty() && artist_fallback_is_trustworthy(track)
    {
        let provider = if manual_artist {
            None
        } else {
            string_at(p, &["/catalog/artist/provider", "/artist/provider"])
                .or_else(|| (track.provider == "spotify").then_some("spotify"))
        };
        let embedded = if track.provider == "local"
            && p.pointer("/manualFields/artist") != Some(&json!(true))
        {
            string_at(p, &["/embeddedIdentifiers/musicbrainzArtistId"])
        } else {
            None
        };
        let id = if manual_artist {
            None
        } else {
            embedded
                .or_else(|| string_at(p, &["/catalog/artist/id", "/artist/id"]))
                // Legacy Spotify playlist rows supplied one artist ID for a
                // flattened display credit. That ID cannot name the whole row.
                .or_else(|| {
                    (!legacy_spotify_display_credit(track))
                        .then(|| string_at(p, &["/artistId"]))
                        .flatten()
                })
        };
        result.push(entity(
            "artist",
            &track.artist,
            track,
            if embedded.is_some() {
                Some("musicbrainz")
            } else {
                provider
            },
            id,
        ));
    }
    if let Some(name) = track.album.as_deref().filter(|v| !v.trim().is_empty()) {
        let provider = album_provider(track);
        let id = provider_album_id(track);
        if track.provider == "local" {
            use sha2::Digest;
            let key = json!([
                normalized(track.album_artist.as_deref().unwrap_or(&track.artist)),
                normalized(name),
                track.release_date,
                track
                    .provenance
                    .pointer("/embeddedIdentifiers/musicbrainzReleaseId")
            ]);
            let local_id = format!("{:x}", sha2::Sha256::digest(key.to_string().as_bytes()));
            result.push(entity("album", name, track, Some("local"), Some(&local_id)));
        } else {
            let mut album = entity("album", name, track, provider, id);
            if let Some(artist) = explicit_album_artist(track) {
                album.artist = artist;
            }
            if track.provider == "youtube" && id.is_some_and(|id| id.starts_with("MPREb_")) {
                album.source_url = id.map(|id| format!("https://music.youtube.com/browse/{id}"));
            }
            result.push(album);
        }
    }
    result
        .into_iter()
        .filter_map(|e| e.validate().ok())
        .collect()
}

/// Set by the app once its background rebuild worker runs; off by default so
/// direct Store users (and tests) keep synchronous, always-current pages.
pub static SERVE_PREVIOUS_ENTITIES: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Browsing pages show the previous artist/album projection while it is stale
/// instead of rebuilding it inside the request: a full rebuild reads and
/// hydrates every saved track and holds the store lock for seconds. The
/// background worker (`Store::refresh_library_entities_if_dirty`) rebuilds it
/// and the frontend reloads on `library-entities-refreshed`. The first build
/// still happens here, since there is nothing to show before it.
pub(super) fn refresh_or_serve_previous(
    hooks: &dyn crate::hooks::StoreHooks,
    conn: &Connection,
) -> Result<()> {
    refresh_or_serve_previous_with(
        hooks,
        conn,
        SERVE_PREVIOUS_ENTITIES.load(std::sync::atomic::Ordering::Relaxed),
    )
}

fn refresh_or_serve_previous_with(
    hooks: &dyn crate::hooks::StoreHooks,
    conn: &Connection,
    serve_previous: bool,
) -> Result<()> {
    if !serve_previous {
        return refresh(hooks, conn);
    }
    let built: bool = conn
        .query_row("SELECT EXISTS(SELECT 1 FROM library_entities)", [], |row| {
            row.get(0)
        })
        .map_err(err)?;
    if built {
        Ok(())
    } else {
        refresh(hooks, conn)
    }
}

pub(super) fn entities_dirty(conn: &Connection) -> Result<bool> {
    conn.query_row(
        "SELECT dirty FROM library_entity_state WHERE id=1",
        [],
        |row| row.get(0),
    )
    .map_err(err)
}

pub(super) fn refresh(hooks: &dyn crate::hooks::StoreHooks, conn: &Connection) -> Result<()> {
    let dirty: bool = conn
        .query_row(
            "SELECT dirty FROM library_entity_state WHERE id=1",
            [],
            |r| r.get(0),
        )
        .map_err(err)?;
    if !dirty {
        return Ok(());
    }
    let trace = std::env::var("BURRATA_PERF_TRACE").is_ok_and(|value| value == "1");
    let started = std::time::Instant::now();
    let mark = |phase, elapsed: std::time::Duration| {
        if trace {
            eprintln!(
                "[perf] library_projection.{phase} elapsed_ms={}",
                elapsed.as_millis()
            );
        }
    };
    // A rebuild takes seconds, and this runs on its own connection too. Read
    // first, then take the write lock only to write: a commit made meanwhile
    // must neither fail the rebuild nor be forgotten.
    let _ = super::local_matches::key_noted_files(conn);
    let mut claimed = Claimed::take(conn)?;
    let version = data_version(conn)?;
    conn.execute_batch("SAVEPOINT library_projection_read")
        .map_err(err)?;
    let tracks = (|| -> Result<Vec<Track>> {
        // Scan the table in storage order and sort saved rows afterward. An
        // ID-index scan would read large metadata pages in random order, even
        // for the unsaved catalog rows it ultimately discards.
        let membership = if super::server_library::has_visible_catalog(conn)? {
            format!(
                "(l.in_library=1 OR {})",
                super::server_library::VISIBLE_TRACK
            )
        } else {
            "l.in_library=1".into()
        };
        let raw_tracks = conn
            .prepare(&format!("SELECT l.metadata FROM catalog_listings l NOT INDEXED WHERE l.id=l.recording_id AND {membership} ORDER BY l.id"))
            .map_err(err)?
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(err)?;
        mark("listings", started.elapsed());
        // Cross-recording reuse supplies playback availability, which artist
        // and album membership do not need. An existing asset still follows
        // normal selection rules because its autotags can change membership.
        let tracks = hydrate_track_batches(
            hooks,
            conn,
            raw_tracks
                .into_iter()
                .map(decode)
                .collect::<Result<Vec<Track>>>()?,
            false,
        )?;
        mark("hydrate", started.elapsed());
        Ok(tracks)
    })();
    conn.execute_batch("RELEASE library_projection_read")
        .map_err(err)?;
    let tracks = tracks?;
    #[cfg(test)]
    tests_between_read_and_write();
    // Inside a caller's transaction the lock is already the caller's matter.
    let own = conn.is_autocommit();
    conn.execute_batch(if own {
        "BEGIN IMMEDIATE"
    } else {
        "SAVEPOINT library_projection"
    })
    .map_err(err)?;
    let result = (|| {
        let local_resolutions = super::local_albums::reconcile(hooks, conn, &tracks)?;
        mark("local_albums", started.elapsed());
        let artist_refs = canonical_refs(conn, "artist")?;
        let album_refs = canonical_refs(conn, "album")?;
        let canonical = |entry: LibraryEntity| {
            let refs = if entry.kind == "artist" {
                &artist_refs
            } else {
                &album_refs
            };
            canonicalize(entry, refs)
        };
        let raws = conn
            .prepare("SELECT payload,explicit_saved FROM library_entity_saves ORDER BY id")
            .map_err(err)?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)))
            .map_err(err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(err)?;
        let mut saved = Vec::new();
        for (raw, active) in raws {
            let mut entry: LibraryEntity = decode(raw)?;
            entry.explicitly_saved = active;
            saved.push(canonical(entry));
        }
        let mut grouped = tracks
            .into_iter()
            .map(|track| {
                let entries = track_entities(&track)
                    .into_iter()
                    .map(&canonical)
                    .collect::<Vec<_>>();
                (track, entries)
            })
            .collect::<Vec<_>>();
        group_album_editions(&mut grouped);
        let mut known_artists = HashMap::<String, LibraryEntity>::new();
        let mut linked_name_counts = HashMap::<String, HashMap<&str, usize>>::new();
        let mut named_refs = HashMap::<String, std::collections::BTreeSet<String>>::new();
        let mut known_artist_names = saved
            .iter()
            .chain(grouped.iter().flat_map(|(_, entries)| entries.iter()))
            .filter(|entry| {
                entry.kind == "artist" && (entry.provider_id.is_some() || !entry.name.contains(','))
            })
            .map(|entry| normalized(&entry.name))
            .collect::<std::collections::HashSet<_>>();
        let mut known_collaborators = std::collections::HashSet::new();
        let mut known_combinations: HashMap<String, Option<Vec<String>>> = HashMap::new();
        for (track, _) in &grouped {
            if track.provenance["manualFields"]["artist"] == true
                || track.provenance["manualFields"]["artistCredits"] == true
            {
                continue;
            }
            let names = spotify_catalog_artist_credits(track)
                .and_then(|credits| {
                    credits
                        .iter()
                        .map(|credit| credit["name"].as_str().map(str::to_owned))
                        .collect::<Option<Vec<_>>>()
                })
                .or_else(|| {
                    hooks
                        .verified_spotify_request_credit_refs(track)
                        .map(|credits| credits.into_iter().map(|credit| credit.name).collect())
                });
            let Some(names) = names else { continue };
            known_artist_names.extend(names.iter().map(|name| normalized(name)));
            if names.len() < 2 {
                continue;
            }
            known_collaborators.extend(names.iter().map(|name| normalized(name)));
            let key = normalized(
                &names
                    .join(", ")
                    .split(',')
                    .map(str::trim)
                    .collect::<Vec<_>>()
                    .join(", "),
            );
            let known = known_combinations
                .entry(key)
                .or_insert_with(|| Some(names.clone()));
            if known.as_ref().is_some_and(|previous| {
                !previous
                    .iter()
                    .map(|name| normalized(name))
                    .eq(names.iter().map(|name| normalized(name)))
            }) {
                *known = None;
            }
        }
        for (track, entries) in &mut grouped {
            if entries
                .iter()
                .filter(|entry| entry.kind == "artist")
                .count()
                == 1
                && entries.iter().any(|entry| {
                    entry.kind == "artist"
                        && entry.provider_id.is_none()
                        && entry.name == track.artist
                })
            {
                if let Some(names) = legacy_spotify_artist_names(
                    track,
                    &known_artist_names,
                    &known_collaborators,
                    &known_combinations,
                ) {
                    entries.retain(|entry| entry.kind != "artist");
                    entries.extend(names.into_iter().filter_map(|name| {
                        entity("artist", name, track, None, None).validate().ok()
                    }));
                }
            }
        }
        for entry in saved
            .iter()
            .chain(grouped.iter().flat_map(|(_, entries)| entries.iter()))
        {
            if entry.kind == "artist" && entry.provider_id.is_some() {
                known_artists
                    .entry(entry.id.clone())
                    .or_insert_with(|| entry.clone());
                if !matches!(entry.provider.as_deref(), Some("subsonic" | "jellyfin")) {
                    named_refs
                        .entry(normalized(&entry.name))
                        .or_default()
                        .insert(entry.id.clone());
                }
            }
        }
        // A verified alias component has one identity even if its providers
        // spell the name differently. Use the label most often credited on
        // saved tracks, with the existing label winning ties.
        for (_, entries) in &grouped {
            for entry in entries.iter().filter(|entry| {
                entry.kind == "artist" && entry.provider_id.is_some() && entry.aliases.len() > 1
            }) {
                *linked_name_counts
                    .entry(entry.id.clone())
                    .or_default()
                    .entry(&entry.name)
                    .or_default() += 1;
            }
        }
        for (id, counts) in linked_name_counts {
            if let Some(entry) = known_artists.get_mut(&id) {
                if let Some((name, _)) = counts.into_iter().max_by_key(|(name, count)| {
                    (*count, *name == entry.name, std::cmp::Reverse(*name))
                }) {
                    entry.name = name.to_owned();
                }
            }
        }
        let mut explicit_album_track_ids =
            HashMap::<String, std::collections::HashSet<String>>::new();
        let mut saved_track_listings = HashMap::<String, Option<String>>::new();
        for entry in saved.iter().filter(|entry| entry.kind == "album") {
            let track_ids = explicit_album_track_ids
                .entry(entry.id.clone())
                .or_default();
            for saved_track_id in &entry.saved_track_ids {
                if !saved_track_listings.contains_key(saved_track_id) {
                    let listing: Option<String> = conn
                        .query_row(
                            "SELECT c.id FROM catalog_listings l JOIN catalog_listings c ON c.id=l.recording_id AND c.id=c.recording_id WHERE l.id=?1 AND c.in_library=1",
                            [saved_track_id],
                            |row| row.get(0),
                        )
                        .optional()
                        .map_err(err)?;
                    saved_track_listings.insert(saved_track_id.clone(), listing);
                }
                if let Some(listing) = saved_track_listings
                    .get(saved_track_id)
                    .and_then(Option::as_ref)
                {
                    track_ids.insert(listing.clone());
                }
            }
        }
        mark("group", started.elapsed());
        conn.execute_batch("DELETE FROM library_local_album_tracks; DELETE FROM library_artist_albums; DELETE FROM library_entity_tracks; DELETE FROM library_entities;")
            .map_err(err)?;
        let mut inserted_entities = std::collections::HashSet::new();
        let mut insert_entity = conn
            .prepare_cached("INSERT OR IGNORE INTO library_entities VALUES(?1,?2,?3)")
            .map_err(err)?;
        let mut insert_track = conn
            .prepare_cached("INSERT OR IGNORE INTO library_entity_tracks VALUES(?1,?2,?3)")
            .map_err(err)?;
        for entry in saved.iter().filter(|e| e.explicitly_saved) {
            if inserted_entities.insert(entry.id.clone()) {
                insert_entity
                    .execute(params![entry.id, entry.kind, encode(entry)?])
                    .map_err(err)?;
            }
        }
        for (track, mut entries) in grouped {
            for entry in &mut entries {
                if entry.kind == "artist" && entry.provider_id.is_none() {
                    if let Some(ids) = named_refs
                        .get(&normalized(&entry.name))
                        .filter(|ids| ids.len() == 1)
                    {
                        if let Some(known) = known_artists.get(ids.first().unwrap()) {
                            *entry = known.clone();
                            entry.explicitly_saved = false;
                        }
                    }
                }
            }
            if let Some(combination) = artist_combination(&track, &entries) {
                entries.push(combination);
            }
            for entry in entries {
                if inserted_entities.insert(entry.id.clone()) {
                    let payload = if entry.kind == "artist" && entry.aliases.len() > 1 {
                        known_artists.get(&entry.id).unwrap_or(&entry)
                    } else {
                        &entry
                    };
                    insert_entity
                        .execute(params![entry.id, entry.kind, encode(payload)?])
                        .map_err(err)?;
                }
                // An explicit album save carries the authoritative ordered
                // occurrences for those listings. Do not also add the
                // track-derived `libraryAlbum` membership: its track-number
                // position is a second row for the same occurrence and
                // inflates counts. Unlisted tracks with the same verified
                // album identity remain eligible for the grouped projection.
                if entry.kind == "album"
                    && explicit_album_track_ids
                        .get(&entry.id)
                        .is_some_and(|ids| ids.contains(&track.id))
                {
                    continue;
                }
                let position = i64::from(track.disc_number.unwrap_or(1)) * 1_000_000
                    + i64::from(track.track_number.unwrap_or(999_999));
                insert_track
                    .execute(params![entry.id, track.id, position])
                    .map_err(err)?;
            }
        }
        mark("entities", started.elapsed());
        // A verified same-edition link chooses one occurrence at each album
        // position, instead of doubling the tracklist for two provider saves.
        for album in saved.iter().filter(|e| e.kind == "album") {
            for (position, id) in album.saved_track_ids.iter().enumerate() {
                let Some(listing) = saved_track_listings.get(id).and_then(Option::as_ref) else {
                    continue;
                };
                conn.execute(
                    "INSERT OR IGNORE INTO library_entities VALUES(?1,'album',?2)",
                    params![album.id, encode(album)?],
                )
                .map_err(err)?;
                conn.execute("INSERT INTO library_entity_tracks SELECT ?1,?2,?3 WHERE NOT EXISTS(SELECT 1 FROM library_entity_tracks WHERE entity_id=?1 AND position=?3)",params![album.id,listing,position as i64]).map_err(err)?;
                conn.execute("INSERT OR IGNORE INTO library_artist_albums SELECT a.entity_id,?1 FROM library_entity_tracks a JOIN library_entities artist ON artist.id=a.entity_id AND artist.kind='artist' WHERE a.listing_id=?2",params![album.id,listing]).map_err(err)?;
            }
        }
        conn.execute("INSERT OR IGNORE INTO library_artist_albums SELECT a.entity_id,b.entity_id FROM library_entity_tracks a JOIN library_entities artist ON artist.id=a.entity_id AND artist.kind='artist' JOIN library_entity_tracks b ON b.listing_id=a.listing_id JOIN library_entities album ON album.id=b.entity_id AND album.kind='album'",[]).map_err(err)?;
        super::local_albums::populate_bindings(hooks, conn, &local_resolutions)?;
        mark("memberships", started.elapsed());
        // Still marked when something was committed after the read began.
        if data_version(conn)? == version {
            conn.execute("UPDATE library_entity_state SET dirty=0", [])
                .map_err(err)?;
        }
        Ok(())
    })();
    let done = result.and_then(|()| {
        conn.execute_batch(if own {
            "COMMIT"
        } else {
            "RELEASE library_projection"
        })
        .map_err(err)
    });
    match &done {
        Ok(()) => claimed.0 = None,
        Err(_) => {
            let _ = conn.execute_batch(if own {
                "ROLLBACK"
            } else {
                "ROLLBACK TO library_projection; RELEASE library_projection"
            });
        }
    }
    done
}

/// A rebuild is about to read whatever the user changed, so from here the mark
/// says only that it is outdated (2); a further change of theirs makes it 1
/// again. Left armed, by a failure or a panic, it gives the 1 back.
struct Claimed<'a>(Option<&'a Connection>);

impl<'a> Claimed<'a> {
    fn take(conn: &'a Connection) -> Result<Self> {
        // Inside a caller's transaction nothing can be committed meanwhile.
        if !conn.is_autocommit() {
            return Ok(Self(None));
        }
        let users = conn
            .execute("UPDATE library_entity_state SET dirty=2 WHERE dirty=1", [])
            .map_err(err)?
            > 0;
        Ok(Self(users.then_some(conn)))
    }
}

impl Drop for Claimed<'_> {
    fn drop(&mut self) {
        let Some(conn) = self.0 else { return };
        if !conn.is_autocommit() {
            let _ = conn.execute_batch("ROLLBACK");
        }
        let _ = conn.execute("UPDATE library_entity_state SET dirty=1 WHERE dirty=2", []);
    }
}

/// Changes when another connection commits.
fn data_version(conn: &Connection) -> Result<i64> {
    conn.query_row("PRAGMA main.data_version", [], |row| row.get(0))
        .map_err(err)
}

#[cfg(test)]
thread_local! {
    static BETWEEN_READ_AND_WRITE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = Default::default();
}

#[cfg(test)]
pub(super) fn between_read_and_write(work: impl FnOnce() + 'static) {
    BETWEEN_READ_AND_WRITE.with(|slot| *slot.borrow_mut() = Some(Box::new(work)));
}

#[cfg(test)]
fn tests_between_read_and_write() {
    if let Some(work) = BETWEEN_READ_AND_WRITE.with(|slot| slot.borrow_mut().take()) {
        work();
    }
}

/// 0 when the lists are current, 2 when only background enrichment changed
/// something since they were built, 1 otherwise.
pub(super) fn entities_change(conn: &Connection) -> Result<i64> {
    conn.query_row(
        "SELECT dirty FROM library_entity_state WHERE id=1",
        [],
        |row| row.get(0),
    )
    .map_err(err)
}

impl Store {
    /// Provider-page buttons need explicit save state without rebuilding the
    /// potentially large Library grouping projection during catalog browsing.
    pub fn library_saved_entity_status(&self, id: &str) -> Result<Option<LibraryEntity>> {
        let conn = self.lock_connection()?;
        let kind = if id.starts_with("artist:") {
            "artist"
        } else {
            "album"
        };
        let refs = canonical_refs(&conn, kind)?;
        let ids = refs.get(id).cloned().unwrap_or_else(|| vec![id.to_owned()]);
        for id in ids {
            let raw: Option<String> = conn
                .query_row(
                    "SELECT payload FROM library_entity_saves WHERE id=?1 AND explicit_saved=1",
                    [id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(err)?;
            if let Some(raw) = raw {
                let mut entry: LibraryEntity = decode(raw)?;
                entry.explicitly_saved = true;
                entry.saved_track_ids.clear();
                return Ok(Some(canonicalize(entry, &refs)));
            }
        }
        Ok(None)
    }

    pub fn library_entity_status(&self, id: &str) -> Result<Option<LibraryEntity>> {
        let conn = self.lock_connection()?;
        refresh(self.hooks.as_ref(), &conn)?;
        let refs = canonical_refs(
            &conn,
            if id.starts_with("artist:") {
                "artist"
            } else {
                "album"
            },
        )?;
        let id = refs
            .get(id)
            .map_or_else(|| id.to_owned(), |refs| refs[0].clone());
        let raw: Option<String> = conn
            .query_row(
                "SELECT payload FROM library_entities WHERE id=?1",
                [&id],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
        raw.map(|raw| {
            let mut entry: LibraryEntity = decode(raw)?;
            entry.track_count = conn
                .query_row(
                    "SELECT COUNT(*) FROM library_entity_tracks WHERE entity_id=?1",
                    [&id],
                    |r| r.get(0),
                )
                .map_err(err)?;
            entry.saved_track_ids.clear();
            Ok(entry)
        })
        .transpose()
    }

    /// Return album entities that contain this exact saved catalog listing.
    pub fn list_library_albums_for_track(
        &self,
        listing_id: &str,
    ) -> Result<Vec<LibraryAlbumTarget>> {
        if listing_id.is_empty() || listing_id.len() > 512 {
            return Ok(Vec::new());
        }
        let conn = self.lock_connection()?;
        refresh(self.hooks.as_ref(), &conn)?;
        let family_ids = album_family_listing_ids(self.hooks.as_ref(), &conn, listing_id)?;
        let family_artist = if family_ids.len() > 1 {
            conn.query_row(
                "SELECT metadata FROM catalog_listings WHERE id=?1 AND id=recording_id AND in_library=1",
                [listing_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(err)?
            .map(decode::<Track>)
            .transpose()?
            .map(|track| inferred_album_artist(&track))
        } else {
            None
        };
        let mut stmt = conn.prepare(
            "SELECT e.payload,(SELECT COUNT(*) FROM library_entity_tracks all_tracks WHERE all_tracks.entity_id=e.id) FROM library_entities e JOIN library_entity_tracks t ON t.entity_id=e.id WHERE e.kind='album' AND t.listing_id=?1 AND EXISTS(SELECT 1 FROM catalog_listings l WHERE l.id=?1 AND l.in_library=1) ORDER BY COALESCE(json_extract(e.payload,'$.explicitlySaved'),0) DESC,e.id",
        ).map_err(err)?;
        let rows = stmt
            .query_map([listing_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, usize>(1)?))
            })
            .map_err(err)?;
        rows.map(|row| {
            let (payload, track_count) = row.map_err(err)?;
            let mut entity: LibraryEntity = decode(payload)?;
            let family_listing_id = (family_ids.len() > track_count).then(|| listing_id.to_owned());
            entity.track_count = if family_listing_id.is_some() {
                family_ids.len()
            } else {
                track_count
            };
            if let Some(artist) = family_artist
                .as_ref()
                .filter(|_| family_listing_id.is_some())
            {
                entity.artist = artist.clone();
            }
            entity.saved_track_ids.clear();
            Ok(LibraryAlbumTarget {
                entity,
                family_listing_id,
            })
        })
        .collect()
    }

    pub fn list_library_album_family_tracks(
        &self,
        listing_id: &str,
        query: &str,
        sort: &str,
        descending: bool,
        availability: &str,
        min_duration: Option<f64>,
        max_duration: Option<f64>,
        limit: usize,
        offset: usize,
        release: Option<ReleaseWindow>,
    ) -> Result<LibraryTrackPage> {
        let play_stats = if is_listening_sort(sort) {
            self.play_stats_snapshot()?
        } else {
            Default::default()
        };
        let conn = self.lock_connection()?;
        refresh(self.hooks.as_ref(), &conn)?;
        let family_ids = album_family_listing_ids(self.hooks.as_ref(), &conn, listing_id)?;
        if family_ids.is_empty() {
            return Ok(LibraryTrackPage {
                tracks: Vec::new(),
                total: 0,
                snapshot_id: None,
            });
        }
        let mut source_positions = std::collections::HashMap::new();
        for chunk in family_ids.chunks(400) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT listing_id,MIN(position) FROM library_entity_tracks WHERE listing_id IN ({placeholders}) GROUP BY listing_id"
                ))
                .map_err(err)?;
            let rows = stmt
                .query_map(rusqlite::params_from_iter(chunk.iter()), |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
                })
                .map_err(err)?;
            for row in rows {
                let (id, position) = row.map_err(err)?;
                source_positions.insert(id, position);
            }
        }
        let mut raw = Vec::with_capacity(family_ids.len());
        for chunk in family_ids.chunks(400) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT metadata FROM catalog_listings WHERE id IN ({placeholders})"
                ))
                .map_err(err)?;
            let rows = stmt
                .query_map(rusqlite::params_from_iter(chunk.iter()), |row| {
                    row.get::<_, String>(0)
                })
                .map_err(err)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(err)?;
            raw.extend(rows);
        }
        let mut tracks = hydrate_page_tracks(
            self.hooks.as_ref(),
            &conn,
            raw.into_iter()
                .map(decode)
                .collect::<Result<Vec<Track>>>()?,
        )?;
        let query = normalized(query);
        tracks.retain(|track| {
            let text = normalized(&format!(
                "{} {} {}",
                track.title,
                track.artist,
                track.album.as_deref().unwrap_or_default()
            ));
            let duration = track.duration_seconds;
            (query.is_empty() || text.contains(&query))
                && (availability == "all"
                    || (availability == "local") == (track.local_availability == "available"))
                && min_duration.is_none_or(|minimum| duration.is_some_and(|value| value >= minimum))
                && max_duration.is_none_or(|maximum| duration.is_some_and(|value| value <= maximum))
                && release.is_none_or(|window| window.matches(track.release_date.as_deref()))
        });
        let listening = listening_values(&conn, sort, &play_stats, &family_ids)?;
        let text_order = crate::track_sort_text::collator()?;
        tracks.sort_by(|left, right| {
            if let Some(values) = &listening {
                // Never played last in both directions, then by title.
                let ordering = match (values.get(&left.id), values.get(&right.id)) {
                    (Some(a), Some(b)) if descending => b.total_cmp(a),
                    (Some(a), Some(b)) => a.total_cmp(b),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                };
                return ordering
                    .then_with(|| text_order.compare(&left.title, &right.title))
                    .then_with(|| left.id.cmp(&right.id));
            }
            let ordering = match sort {
                "title" => normalized(&left.title).cmp(&normalized(&right.title)),
                "artist" => normalized(&left.artist).cmp(&normalized(&right.artist)),
                "album" => normalized(left.album.as_deref().unwrap_or_default())
                    .cmp(&normalized(right.album.as_deref().unwrap_or_default())),
                "releaseDate" => left.release_date.cmp(&right.release_date),
                "duration" => left
                    .duration_seconds
                    .partial_cmp(&right.duration_seconds)
                    .unwrap_or(std::cmp::Ordering::Equal),
                _ => source_positions
                    .get(&left.id)
                    .cmp(&source_positions.get(&right.id)),
            };
            let ordering = if descending {
                ordering.reverse()
            } else {
                ordering
            };
            ordering.then_with(|| left.id.cmp(&right.id))
        });
        let total = tracks.len();
        let start = offset.min(total);
        let end = start.saturating_add(limit.clamp(1, 200)).min(total);
        Ok(LibraryTrackPage {
            tracks: tracks[start..end].to_vec(),
            total,
            snapshot_id: None,
        })
    }

    pub fn list_library_entities(
        &self,
        kind: &str,
        artist_id: Option<&str>,
        query: &str,
        limit: usize,
        offset: usize,
    ) -> Result<LibraryEntityPage> {
        self.list_library_entities_filtered(
            kind,
            artist_id,
            query,
            None,
            None,
            "name",
            false,
            limit,
            offset,
            ArtistGrouping::Individual,
        )
    }

    pub fn list_library_entities_filtered(
        &self,
        kind: &str,
        artist_id: Option<&str>,
        query: &str,
        source: Option<&str>,
        year: Option<&str>,
        sort: &str,
        descending: bool,
        limit: usize,
        offset: usize,
        artist_grouping: ArtistGrouping,
    ) -> Result<LibraryEntityPage> {
        self.list_library_entities_by_source(
            kind,
            artist_id,
            query,
            source,
            year,
            sort,
            descending,
            limit,
            offset,
            artist_grouping,
            None,
            None,
        )
    }

    pub fn list_library_entities_by_source(
        &self,
        kind: &str,
        artist_id: Option<&str>,
        query: &str,
        source: Option<&str>,
        year: Option<&str>,
        sort: &str,
        descending: bool,
        limit: usize,
        offset: usize,
        artist_grouping: ArtistGrouping,
        added_from: Option<&str>,
        countries: Option<&[String]>,
    ) -> Result<LibraryEntityPage> {
        if !matches!(kind, "artist" | "album") {
            return Err("Unknown library entity kind".into());
        }
        let listening_sort = is_listening_sort(sort);
        let play_stats = if listening_sort {
            self.play_stats_snapshot()?
        } else {
            Default::default()
        };
        let conn = self.lock_connection()?;
        refresh_or_serve_previous(self.hooks.as_ref(), &conn)?;
        if listening_sort {
            play_stats::materialize(&conn, &play_stats)?;
        }
        let artist_id = artist_id
            .map(|id| -> Result<String> {
                let artist_refs = canonical_refs(&conn, "artist")?;
                Ok(artist_refs
                    .get(id)
                    .map_or_else(|| id.to_owned(), |refs| refs[0].clone()))
            })
            .transpose()?;
        let grouping_filter = match (kind, artist_grouping) {
            ("artist", ArtistGrouping::Credited) => "AND e.id GLOB 'artist:combination:*'",
            ("artist", ArtistGrouping::Individual) => "AND e.id NOT GLOB 'artist:combination:*'",
            _ => "",
        };
        let catalog_source = "unicode_lower(json_extract(e.payload,'$.provider'))";
        let (search_sources, source_filter, sort_source) = if kind == "artist"
            && matches!(artist_grouping, ArtistGrouping::Credited)
        {
            let track_source = "unicode_lower(COALESCE(NULLIF(json_extract(l.metadata,'$.provenance.catalogProvider'),''),NULLIF(l.provider,'catalog')))";
            let members = "FROM library_entity_tracks t JOIN catalog_listings l ON l.id=t.listing_id WHERE t.entity_id=e.id";
            (
                    format!("OR EXISTS(SELECT 1 {members} AND instr({track_source},?2)>0)"),
                    format!("EXISTS(SELECT 1 {members} AND ((?6='__metadata__' AND {track_source} IS NULL) OR {track_source}=unicode_lower(?6)))"),
                    format!("COALESCE((SELECT MIN({track_source}) {members}),'')"),
                )
        } else {
            (
                    String::new(),
                    format!("(?6='__metadata__' AND {catalog_source} IS NULL) OR {catalog_source}=unicode_lower(?6)"),
                    format!("COALESCE({catalog_source},'')"),
                )
        };
        let artist_match = "instr(search_fold(json_extract(e.payload,'$.name')),?2)>0 OR instr(COALESCE(search_fold(json_extract(e.payload,'$.provider')),''),?2)>0";
        // An empty search matched every non-null album text. Keep that null
        // behavior without building and lowercasing every album's search text.
        let query = search_normalized(query);
        let album_match = if query.is_empty() {
            "json_extract(e.payload,'$.name') IS NOT NULL AND json_extract(e.payload,'$.artist') IS NOT NULL"
        } else {
            "instr(search_fold(json_extract(e.payload,'$.name') || ' ' || json_extract(e.payload,'$.artist') || ' ' || COALESCE(json_extract(e.payload,'$.releaseDate'),'') || ' ' || COALESCE(json_extract(e.payload,'$.provider'),'')),?2)>0"
        };
        let text_match = if kind == "artist" {
            artist_match
        } else {
            album_match
        };
        let saved_members = "FROM library_entity_tracks t JOIN catalog_listings l ON l.id=t.listing_id WHERE t.entity_id=e.id AND l.in_library=1";
        let source = source
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .filter(|value| {
                *value == "__saved__"
                    || server_library::SourceSelection::for_library_source(value).is_some()
            });
        let selection = source.and_then(server_library::SourceSelection::for_library_source);
        let source_condition = if let Some(selection) = selection {
            let mut conditions = vec!["0".to_owned()];
            if selection.saved {
                conditions.push(format!(
                    "json_extract(e.payload,'$.explicitlySaved')=1 OR EXISTS(SELECT 1 {saved_members})"
                ));
            }
            for (provider, selected) in [
                ("jellyfin", selection.jellyfin),
                ("subsonic", selection.subsonic),
            ] {
                if !selected {
                    continue;
                }
                if kind == "artist" && matches!(artist_grouping, ArtistGrouping::Credited) {
                    conditions.push(format!("EXISTS(SELECT 1 FROM library_entity_tracks t JOIN catalog_listings l ON l.id=t.listing_id WHERE t.entity_id=e.id AND l.provider='{provider}')"));
                } else {
                    conditions.push(format!("{catalog_source}='{provider}'"));
                }
            }
            conditions.join(" OR ")
        } else {
            format!("(?4='__saved__' AND (json_extract(e.payload,'$.explicitlySaved')=1 OR EXISTS(SELECT 1 {saved_members})))")
        };
        let filter = format!("e.kind=?1 {grouping_filter} AND ({text_match} {search_sources}) AND (?3 IS NULL OR EXISTS(SELECT 1 FROM library_artist_albums membership WHERE membership.artist_id=?3 AND membership.album_id=e.id)) AND (?4 IS NULL OR {source_condition}) AND (?5 IS NULL OR substr(release_date_iso(json_extract(e.payload,'$.releaseDate')),1,4)=?5) AND (?6 IS NULL OR {source_filter})");
        let year = year
            .filter(|value| value.len() == 4 && value.bytes().all(|byte| byte.is_ascii_digit()));
        let track_count = if source == Some("__saved__") {
            format!("(SELECT COUNT(*) {saved_members})")
        } else {
            "(SELECT COUNT(*) FROM library_entity_tracks t WHERE t.entity_id=e.id)".into()
        };
        let album_count = if source == Some("__saved__") {
            "(SELECT COUNT(*) FROM library_artist_albums m JOIN library_entities a ON a.id=m.album_id
                WHERE m.artist_id=e.id AND (json_extract(a.payload,'$.explicitlySaved')=1 OR EXISTS(
                SELECT 1 FROM library_entity_tracks t JOIN catalog_listings l ON l.id=t.listing_id WHERE t.entity_id=a.id AND l.in_library=1)))"
        } else {
            "(SELECT COUNT(*) FROM library_artist_albums membership WHERE membership.artist_id=e.id)"
        };
        // A song counts once per album or artist, however many listings of it they hold.
        let entity_plays = |aggregate: &str| {
            format!("(SELECT {aggregate} FROM temp.page_play_stats WHERE recording_id IN (SELECT l.recording_id FROM library_entity_tracks t JOIN catalog_listings l ON l.id=t.listing_id WHERE t.entity_id=e.id))")
        };
        let last_played = entity_plays("MAX(last_played)");
        let my_plays = entity_plays("SUM(plays)");
        // "Date added" of an album or artist is that of its newest added song.
        let newest_added = {
            let metadata = "CASE WHEN r.manual_metadata='{}' THEN l.metadata ELSE json_patch(l.metadata,r.manual_metadata) END";
            let added = crate::track_sort_sql::expression("dateAdded", metadata)
                .ok_or("Date added cannot be sorted")?;
            let saved = if source == Some("__saved__") {
                " AND l.in_library=1"
            } else {
                ""
            };
            format!("(SELECT MAX({added}) FROM library_entity_tracks t JOIN catalog_listings l ON l.id=t.listing_id JOIN recordings r ON r.id=l.recording_id WHERE t.entity_id=e.id{saved})")
        };
        let order = match sort {
            "lastPlayed" => last_played.as_str(),
            "myPlays" => my_plays.as_str(),
            "dateAdded" => newest_added.as_str(),
            "artist" => "COALESCE(json_extract(e.payload,'$.artist'),'') COLLATE TRACK_TEXT",
            "year" => "release_date_iso(json_extract(e.payload,'$.releaseDate'))",
            "source" => &sort_source,
            "tracks" => &track_count,
            _ => "COALESCE(json_extract(e.payload,'$.name'),'') COLLATE TRACK_TEXT",
        };
        let direction = match (descending, sort) {
            (true, "lastPlayed" | "myPlays" | "dateAdded") => "DESC NULLS LAST",
            (false, "lastPlayed" | "myPlays" | "dateAdded") => "ASC NULLS LAST",
            (true, _) => "DESC",
            (false, _) => "ASC",
        };
        let countries = countries.filter(|_| kind == "artist");
        let mut facets = Vec::new();
        let mut filter = filter;
        if let Some(wanted) = countries {
            let mut counted = conn
                .prepare(&format!("SELECT {ARTIST_COUNTRY} AS code,COUNT(*) FROM library_entities e WHERE {filter} GROUP BY code ORDER BY COUNT(*) DESC,code"))
                .map_err(err)?;
            let rows = counted
                .query_map(
                    params![kind, query, artist_id, source, year, added_from],
                    |r| {
                        Ok(LibraryCountry {
                            code: r.get(0)?,
                            count: r.get(1)?,
                        })
                    },
                )
                .map_err(err)?;
            for row in rows {
                facets.push(row.map_err(err)?);
            }
            // Only plain ISO letters reach the statement.
            let chosen = wanted
                .iter()
                .filter(|code| {
                    code.len() <= 2 && code.bytes().all(|byte| byte.is_ascii_uppercase())
                })
                .map(|code| format!("'{code}'"))
                .collect::<Vec<_>>();
            if !chosen.is_empty() {
                filter = format!("{filter} AND {ARTIST_COUNTRY} IN ({})", chosen.join(","));
            }
        }
        let total = conn
            .query_row(
                &format!("SELECT COUNT(*) FROM library_entities e WHERE {filter}"),
                params![kind, query, artist_id, source, year, added_from],
                |r| r.get(0),
            )
            .map_err(err)?;
        let mut stmt = conn.prepare(&format!("SELECT e.payload,COALESCE(json_extract(e.payload,'$.explicitlySaved'),0),{track_count},{album_count} FROM library_entities e WHERE {filter} ORDER BY {order} {direction},COALESCE(json_extract(e.payload,'$.name'),'') COLLATE TRACK_TEXT,e.id LIMIT ?7 OFFSET ?8")).map_err(err)?;
        let rows = stmt
            .query_map(
                params![
                    kind,
                    query,
                    artist_id,
                    source,
                    year,
                    added_from,
                    limit.clamp(1, 200) as i64,
                    offset as i64
                ],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, bool>(1)?,
                        r.get::<_, usize>(2)?,
                        r.get::<_, usize>(3)?,
                    ))
                },
            )
            .map_err(err)?;
        let mut items = Vec::new();
        for row in rows {
            let (raw, saved, tracks, albums) = row.map_err(err)?;
            let mut e: LibraryEntity = decode(raw)?;
            e.explicitly_saved = saved;
            e.track_count = tracks;
            e.album_count = albums;
            e.saved_track_ids.clear();
            items.push(e);
        }
        Ok(LibraryEntityPage {
            items,
            total,
            countries: facets,
        })
    }

    pub fn list_library_entity_tracks(
        &self,
        id: &str,
        query: &str,
        sort: &str,
        descending: bool,
        availability: &str,
        min_duration: Option<f64>,
        max_duration: Option<f64>,
        limit: usize,
        offset: usize,
    ) -> Result<LibraryTrackPage> {
        self.list_library_entity_tracks_with_scope(
            id,
            query,
            sort,
            descending,
            availability,
            min_duration,
            max_duration,
            limit,
            offset,
            false,
            None,
        )
    }

    /// Serialize checks per entity, never holding the writer during disk I/O.
    /// Sequential pages may reuse a result for one second. SQLite total_changes
    /// includes our temporary page rows, so count projection invalidations
    /// separately on this writer and use data_version for other connections.
    fn entity_present_recordings(&self, id: &str) -> Result<Present> {
        let slot = {
            let mut slots = self
                .entity_presence
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if slots.len() >= 16 && !slots.contains_key(id) {
                slots.retain(|_, slot| std::sync::Arc::strong_count(slot) > 1);
            }
            slots.entry(id.to_owned()).or_default().clone()
        };
        let mut done = slot.lock().unwrap_or_else(|e| e.into_inner());
        let (version, paths) = {
            let conn = self.lock_connection()?;
            refresh_or_serve_previous(self.hooks.as_ref(), &conn)?;
            conn.execute_batch("CREATE TEMP TABLE IF NOT EXISTS presence_revision AS SELECT 0 AS n;
                CREATE TEMP TRIGGER IF NOT EXISTS presence_dirty AFTER UPDATE ON main.library_entity_state
                BEGIN UPDATE presence_revision SET n=n+1; END;").map_err(err)?;
            let version = (
                conn.query_row("SELECT n FROM presence_revision", [], |r| r.get(0))
                    .map_err(err)?,
                conn.query_row("PRAGMA main.data_version", [], |r| r.get(0))
                    .map_err(err)?,
            );
            if let Some((at, previous, present)) = done.as_ref() {
                if *previous == version && at.elapsed() < std::time::Duration::from_secs(1) {
                    return Ok(present.clone());
                }
            }
            let kind = if id.starts_with("artist:") {
                "artist"
            } else {
                "album"
            };
            let refs = canonical_refs(&conn, kind)?;
            let id = refs
                .get(id)
                .map_or_else(|| id.to_owned(), |refs| refs[0].clone());
            // Only this entity's recordings are checked on disk, not every local file of the library.
            let candidates = "SELECT l2.recording_id FROM library_entity_tracks t2 JOIN catalog_listings l2 ON l2.id=t2.listing_id WHERE t2.entity_id=?1 UNION SELECT t3.listing_id FROM library_entity_tracks t3 WHERE t3.entity_id=?1";
            let paths=conn.prepare(&format!("SELECT recording_id,path FROM local_assets WHERE recording_id IN ({candidates}) UNION ALL SELECT b.catalog_listing_id,a.path FROM library_local_album_tracks b JOIN local_assets a ON a.id=b.asset_id AND a.hash=b.file_hash WHERE b.catalog_listing_id IN ({candidates})")).map_err(err)?.query_map([&id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).map_err(err)?.collect::<rusqlite::Result<Vec<_>>>().map_err(err)?;
            (version, paths)
        };
        let present: Present = std::sync::Arc::new(
            paths
                .into_iter()
                .filter(|(_, path)| {
                    burrata_core::local_source::is_file_without_host(Path::new(path))
                })
                .map(|(recording, _)| recording)
                .collect(),
        );
        *done = Some((std::time::Instant::now(), version, present.clone()));
        Ok(present)
    }

    pub fn list_library_entity_tracks_with_scope(
        &self,
        id: &str,
        query: &str,
        sort: &str,
        descending: bool,
        availability: &str,
        min_duration: Option<f64>,
        max_duration: Option<f64>,
        limit: usize,
        offset: usize,
        saved_only: bool,
        release: Option<ReleaseWindow>,
    ) -> Result<LibraryTrackPage> {
        // Filesystem checks run before the connection lock is taken and are
        // shared between the pages of one query (see `entity_present_recordings`).
        let present = if availability != "all" {
            Some(self.entity_present_recordings(id)?)
        } else {
            None
        };
        let listening_sort = play_stats::recording_sort_sql(sort, "l.recording_id");
        let play_stats = if listening_sort.is_some() {
            self.play_stats_snapshot()?
        } else {
            Default::default()
        };
        let conn = self.lock_connection()?;
        refresh_or_serve_previous(self.hooks.as_ref(), &conn)?;
        if listening_sort.is_some() {
            play_stats::materialize(&conn, &play_stats)?;
        }
        let kind = if id.starts_with("artist:") {
            "artist"
        } else {
            "album"
        };
        let refs = canonical_refs(&conn, kind)?;
        let id = refs
            .get(id)
            .map_or_else(|| id.to_owned(), |refs| refs[0].clone());
        let metadata = "CASE WHEN r.manual_metadata='{}' THEN l.metadata ELSE json_patch(l.metadata,COALESCE(r.manual_metadata,'{}')) END";
        conn.execute_batch("CREATE TEMP TABLE IF NOT EXISTS library_present_recordings(recording_id TEXT PRIMARY KEY); DELETE FROM library_present_recordings;").map_err(err)?;
        if let Some(present) = present {
            for recording in present.iter() {
                conn.execute(
                    "INSERT OR IGNORE INTO library_present_recordings VALUES(?1)",
                    [recording],
                )
                .map_err(err)?;
            }
        }
        let local = "EXISTS(SELECT 1 FROM library_present_recordings a WHERE a.recording_id=l.recording_id)";
        let duration = format!("json_extract({metadata},'$.durationSeconds')");
        let saved_filter = if saved_only {
            " AND l.in_library=1"
        } else {
            ""
        };
        let mut filter = format!("t.entity_id=?1 AND instr(search_fold(json_extract({metadata},'$.title') || ' ' || json_extract({metadata},'$.artist') || ' ' || COALESCE(json_extract({metadata},'$.album'),'')),?2)>0 AND (?3='all' OR (?3='local')={local}) AND (?4 IS NULL OR {duration}>=?4) AND (?5 IS NULL OR {duration}<=?5){saved_filter}");
        if let Some(window) = release {
            filter.push_str(" AND ");
            filter.push_str(&crate::track_sort_sql::release_filter(metadata, window));
        }
        let from = "FROM library_entity_tracks t JOIN catalog_listings l ON l.id=t.listing_id JOIN recordings r ON r.id=l.recording_id";
        let q = search_normalized(query);
        let total = conn
            .query_row(
                &format!("SELECT COUNT(*) {from} WHERE {filter}"),
                params![id, q, availability, min_duration, max_duration],
                |r| r.get(0),
            )
            .map_err(err)?;
        let column = match sort {
            "title" => "title",
            "artist" => "artist",
            "album" => "album",
            "releaseDate" => "releaseDate",
            "duration" => "durationSeconds",
            _ => "",
        };
        let expression = if column.is_empty() {
            "t.position".to_owned()
        } else if column == "durationSeconds" {
            duration
        } else {
            format!("unicode_lower(json_extract({metadata},'$.{column}'))")
        };
        let direction = if descending { "DESC" } else { "ASC" };
        let order = match &listening_sort {
            Some(value) => format!("{value} {direction} NULLS LAST,json_extract({metadata},'$.title') COLLATE TRACK_TEXT"),
            None => format!("{expression} {direction}"),
        };
        let mut stmt = conn.prepare(&format!("SELECT l.metadata,t.position,l.id {from} WHERE {filter} ORDER BY {order},l.id LIMIT ?6 OFFSET ?7")).map_err(err)?;
        let raws = stmt
            .query_map(
                params![
                    id,
                    q,
                    availability,
                    min_duration,
                    max_duration,
                    limit.clamp(1, 200) as i64,
                    offset as i64
                ],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .map_err(err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(err)?;
        let identities = raws
            .iter()
            .map(|(_, position, id)| (*position, id.clone()))
            .collect::<Vec<_>>();
        let mut tracks = hydrate_page_tracks(
            self.hooks.as_ref(),
            &conn,
            raws.into_iter()
                .map(|(raw, _, _)| raw)
                .map(decode)
                .collect::<Result<Vec<Track>>>()?,
        )?;
        for (track, (position, listing)) in tracks.iter_mut().zip(identities) {
            super::local_albums::overlay(&conn, &id, &listing, position, track)?;
        }
        let snapshot_id = id.split(':').nth(2)
            .filter(|provider| matches!(*provider, "subsonic" | "jellyfin"))
            .map(|provider| conn.query_row("SELECT account || ':' || revision || ':' || visible FROM library_server_catalogs WHERE provider=?1", [provider], |row| row.get(0)).optional())
            .transpose().map_err(err)?.flatten();
        Ok(LibraryTrackPage {
            tracks,
            total,
            snapshot_id,
        })
    }

    pub fn save_library_artist(&self, entry: LibraryEntity) -> Result<LibraryEntity> {
        let entry = entry.validate()?;
        if entry.kind != "artist" {
            return Err("Expected an artist".into());
        }
        let conn = self.lock_connection()?;
        conn.execute("INSERT INTO library_entity_saves(id,kind,payload,explicit_saved) VALUES(?1,?2,?3,1) ON CONFLICT(id) DO UPDATE SET payload=excluded.payload,explicit_saved=1", params![entry.id,entry.kind,encode(&entry)?]).map_err(err)?;
        let refs = canonical_refs(&conn, "artist")?;
        Ok(canonicalize(
            LibraryEntity {
                explicitly_saved: true,
                ..entry
            },
            &refs,
        ))
    }

    pub fn remove_library_entity_save(&self, id: &str) -> Result<()> {
        let kind = if id.starts_with("artist:") {
            "artist"
        } else {
            "album"
        };
        let conn = self.lock_connection()?;
        let refs = canonical_refs(&conn, kind)?;
        let ids = refs.get(id).cloned().unwrap_or_else(|| vec![id.to_owned()]);
        let tx = conn.unchecked_transaction().map_err(err)?;
        for id in ids {
            tx.execute(
                "UPDATE library_entity_saves SET explicit_saved=0 WHERE id=?1",
                [id],
            )
            .map_err(err)?;
        }
        tx.commit().map_err(err)?;
        Ok(())
    }

    pub fn save_library_album(
        &self,
        entry: LibraryEntity,
        tracks: Vec<Track>,
        expected_count: usize,
    ) -> Result<LibraryEntity> {
        let mut entry = entry;
        if let Some(first) = tracks.first() {
            if let (Some(provider), Some(id)) = (
                first
                    .provenance
                    .get("catalogProvider")
                    .and_then(Value::as_str),
                first.provenance.get("releaseId").and_then(Value::as_str),
            ) {
                if entry.provider.as_deref() == Some(provider)
                    && tracks
                        .iter()
                        .all(|t| t.provenance.get("releaseId").and_then(Value::as_str) == Some(id))
                {
                    entry.provider_id = Some(id.to_owned());
                    entry.source_url = Some(first.source_url.clone());
                    if first.release_date.is_some() {
                        entry.release_date = first.release_date.clone();
                    }
                }
            }
        }
        let mut entry = entry.validate()?;
        if entry.kind != "album"
            || tracks.is_empty()
            || tracks.len() > 10_000
            || expected_count != tracks.len()
            || entry
                .total_tracks
                .is_some_and(|total| total != expected_count)
        {
            return Err("The complete album tracklist is required; retry loading the album or save loaded tracks instead".into());
        }
        for track in &tracks {
            if track.provider.is_empty()
                || track.provider_id.is_empty()
                || track.id != format!("{}:{}", track.provider, track.provider_id)
            {
                return Err("Invalid album track identity".into());
            }
        }
        entry.saved_track_ids = tracks.iter().map(|t| t.id.clone()).collect();
        entry.total_tracks = Some(expected_count);
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        for mut track in tracks {
            if !track.provenance.is_object() {
                track.provenance = json!({});
            }
            track.provenance["libraryAlbum"] =
                json!({"provider":entry.provider,"id":entry.provider_id});
            track.album = Some(entry.name.clone());
            track.album_artist = Some(entry.artist.clone());
            track.release_date = entry.release_date.clone();
            track.track_total = Some(expected_count as u32);
            if track.track_number.is_none() {
                track.track_number = track
                    .provenance
                    .get("position")
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok());
            }
            upsert_track(&tx, &track, false)?;
            promote_track(&tx, &track.id)?;
        }
        tx.execute("INSERT INTO library_entity_saves(id,kind,payload,explicit_saved) VALUES(?1,?2,?3,1) ON CONFLICT(id) DO UPDATE SET payload=excluded.payload,explicit_saved=1",params![entry.id,entry.kind,encode(&entry)?]).map_err(err)?;
        tx.commit().map_err(err)?;
        let refs = canonical_refs(&conn, "album")?;
        Ok(canonicalize(
            LibraryEntity {
                explicitly_saved: true,
                ..entry
            },
            &refs,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str) -> Track {
        Track {
            id: format!("fixture:{id}"),
            provider: "fixture".into(),
            provider_id: id.into(),
            title: id.into(),
            artist: "Main Artist".into(),
            album: Some("Album".into()),
            album_artist: Some("Main Artist".into()),
            ..Default::default()
        }
    }
    fn db() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&dir.path().join("library.sqlite")).unwrap();
        (dir, store)
    }

    #[test]
    fn rr6_sequential_presence_reused_until_mutation() {
        let (_dir, store) = db();
        let check = || store.entity_present_recordings("artist:fixture").unwrap();
        let first = check();
        assert!(std::sync::Arc::ptr_eq(&first, &check()));
        upsert_track(&store.lock_connection().unwrap(), &track("new"), true).unwrap();
        assert!(!std::sync::Arc::ptr_eq(&first, &check()));
    }

    #[test]
    fn stale_projection_is_served_until_the_background_rebuild() {
        let (_dir, store) = db();
        let conn = store.lock_connection().unwrap();
        upsert_track(&conn, &track("first-saved"), true).unwrap();
        // Nothing built yet: the first page builds synchronously even when serving previous.
        refresh_or_serve_previous_with(&crate::hooks::NoopStoreHooks, &conn, true).unwrap();
        assert!(!entities_dirty(&conn).unwrap());
        let built: usize = conn
            .query_row("SELECT COUNT(*) FROM library_entities", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert!(built > 0);

        upsert_track(&conn, &track("second-saved"), true).unwrap();
        assert!(entities_dirty(&conn).unwrap());
        // A built projection is served as-is and stays marked stale for the worker.
        refresh_or_serve_previous_with(&crate::hooks::NoopStoreHooks, &conn, true).unwrap();
        assert!(entities_dirty(&conn).unwrap());
        // Synchronous mode (tests, direct Store users) rebuilds immediately.
        refresh_or_serve_previous_with(&crate::hooks::NoopStoreHooks, &conn, false).unwrap();
        assert!(!entities_dirty(&conn).unwrap());
        drop(conn);
        upsert_track(
            &store.lock_connection().unwrap(),
            &track("third-saved"),
            true,
        )
        .unwrap();
        assert!(store.library_entities_dirty().unwrap());
        assert!(store.refresh_library_entities_if_dirty().unwrap());
        assert!(!store.refresh_library_entities_if_dirty().unwrap());
    }

    #[test]
    fn rebuilding_artist_and_album_membership_skips_cross_recording_playback_lookup() {
        let (_dir, store) = db();
        let mut song = track("saved-projection");
        song.duration_seconds = Some(200.0);
        let conn = store.lock_connection().unwrap();
        upsert_track(&conn, &song, true).unwrap();
        refresh(&crate::hooks::NoopStoreHooks, &conn).unwrap();

        let entity_count: usize = conn
            .query_row("SELECT COUNT(*) FROM library_entities", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(entity_count, 2);
        let performed_playback_lookup: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_temp_master WHERE name='request_local_match_artist_keys')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!performed_playback_lookup);
    }

    #[test]
    fn album_badges_only_include_saved_recordings_not_cached_catalog_rows() {
        let (_dir, store) = db();
        let saved = track("saved");
        let cached = track("cached");
        store.save_library_tracks(&[saved.clone()]).unwrap();
        store.cache_track(&cached).unwrap();
        assert_eq!(
            store
                .library_track_membership(&[saved.clone(), cached])
                .unwrap(),
            vec![saved.id]
        );
    }

    #[test]
    fn album_badges_follow_verified_recording_merges() {
        let (_dir, store) = db();
        let saved = track("saved-primary");
        let alias = track("verified-alias");
        store.save_library_tracks(&[saved.clone()]).unwrap();
        store.cache_track(&alias).unwrap();
        store
            .merge_recordings(&saved.id, std::slice::from_ref(&alias.id))
            .unwrap();
        assert_eq!(
            store.library_track_membership(&[alias.clone()]).unwrap(),
            vec![alias.id]
        );
    }

    #[test]
    fn membership_reads_are_bounded_and_do_not_save_catalog_tracks() {
        let (_dir, store) = db();
        let catalog = track("not-saved");
        assert!(store
            .library_track_membership(&vec![catalog.clone(); 501])
            .is_err());
        assert!(store
            .library_track_membership(&[catalog.clone()])
            .unwrap()
            .is_empty());
        assert!(store.get_library_track(&catalog.id).unwrap().is_none());
    }

    #[test]
    fn exact_saved_listing_resolves_its_local_album_membership() {
        let (_dir, store) = db();
        let mut saved = track("exact-album-listing");
        saved.title = "Super Real".into();
        saved.artist = "Nipsey Hussle".into();
        saved.album = Some("Prolific".into());
        store.save_library_tracks(&[saved.clone()]).unwrap();

        let albums = store.list_library_albums_for_track(&saved.id).unwrap();
        assert_eq!(albums.len(), 1);
        assert_eq!(albums[0].entity.kind, "album");
        assert_eq!(albums[0].entity.name, "Prolific");
        assert_eq!(albums[0].entity.track_count, 1);
        assert_eq!(albums[0].family_listing_id, None);
        assert!(store
            .list_library_albums_for_track("not-a-saved-listing")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn saved_album_family_uses_feature_credit_artwork_and_provider_without_merging_editions() {
        let (_dir, store) = db();
        let mut atomic_credit = track("atomic-credit");
        atomic_credit.title = "Sample (feat. BH)".into();
        atomic_credit.artist = "Earth, Wind & Fire, BH".into();
        atomic_credit.album_artist = None;
        assert_eq!(inferred_album_artist(&atomic_credit), "Earth, Wind & Fire");

        let artist_refs = json!([
            {"provider":"spotify","id":"nipsey-id","name":"Nipsey Hussle"},
            {"provider":"spotify","id":"bino-id","name":"Bino Rideaux"}
        ]);
        let mut rows = Vec::new();
        for (id, title, artist) in [
            (
                "make-believe",
                "Make Believe",
                "Nipsey Hussle, Bino Rideaux",
            ),
            ("super-real", "Super Real", "Nipsey Hussle, Bino Rideaux"),
            ("five-horses", "500 Horses", "Nipsey Hussle, Bino Rideaux"),
            (
                "reckless",
                "Reckless (feat. Static Major)",
                "Nipsey Hussle, Bino Rideaux, Static Major",
            ),
            (
                "all-summer",
                "All Summer (feat. BH)",
                "Nipsey Hussle, Bino Rideaux, BH",
            ),
        ] {
            let mut saved = track(id);
            saved.id = format!("spotify:{id}");
            saved.provider = "spotify".into();
            saved.provider_id = id.into();
            saved.title = title.into();
            saved.artist = artist.into();
            saved.album_artist = None;
            saved.album = Some("PROLIFIC".into());
            saved.artwork_url = Some("https://i.scdn.co/image/prolific-cover".into());
            saved.track_number = Some((rows.len() + 1) as u32);
            saved.provenance = if id == "all-summer" {
                json!({"catalog":{"provider":"spotify","providerId":id,"verified":true}})
            } else {
                json!({"catalog":{"provider":"spotify","providerId":id,"verified":true,"artists":artist_refs}})
            };
            rows.push(saved);
        }
        let mut other_cover = rows[0].clone();
        other_cover.id = "spotify:other-cover-edition".into();
        other_cover.provider_id = "other-cover-edition".into();
        other_cover.artwork_url = Some("https://i.scdn.co/image/other-edition".into());
        let mut other_artist = rows[0].clone();
        other_artist.id = "spotify:other-artist-edition".into();
        other_artist.provider_id = "other-artist-edition".into();
        other_artist.artist = "Different Artist".into();
        other_artist.album_artist = Some("Different Artist".into());
        let mut other_provider = rows[0].clone();
        other_provider.id = "musicbrainz:other-provider-edition".into();
        other_provider.provider = "musicbrainz".into();
        other_provider.provider_id = "other-provider-edition".into();
        let mut known_other_release = rows[0].clone();
        known_other_release.id = "spotify:known-other-release".into();
        known_other_release.provider_id = "known-other-release".into();
        known_other_release.provenance["recordingContext"] =
            json!({"albumId":"different-spotify-album"});
        rows.extend([
            other_cover,
            other_artist,
            other_provider,
            known_other_release,
        ]);
        store.save_library_tracks(&rows).unwrap();

        let targets = store
            .list_library_albums_for_track("spotify:all-summer")
            .unwrap();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].entity.artist, "Nipsey Hussle, Bino Rideaux");
        assert_eq!(
            targets[0].family_listing_id.as_deref(),
            Some("spotify:all-summer")
        );
        assert_eq!(targets[0].entity.track_count, 5);
        let family = store
            .list_library_album_family_tracks(
                "spotify:all-summer",
                "",
                "sourceOrder",
                false,
                "all",
                None,
                None,
                200,
                0,
                None,
            )
            .unwrap();
        assert_eq!(family.total, 5);
        assert!(family
            .tracks
            .iter()
            .any(|row| row.title == "All Summer (feat. BH)" && row.artist.ends_with(", BH")));
        assert!(!family
            .tracks
            .iter()
            .any(|row| row.id.ends_with("other-cover-edition")));
        assert!(!family
            .tracks
            .iter()
            .any(|row| row.id.ends_with("other-artist-edition")));
        assert!(!family
            .tracks
            .iter()
            .any(|row| row.id.ends_with("other-provider-edition")));
        assert!(!family
            .tracks
            .iter()
            .any(|row| row.id.ends_with("known-other-release")));
    }

    #[test]
    fn album_family_credit_support_must_come_from_a_compatible_member() {
        let (_dir, store) = db();
        let mut seed = track("family-seed");
        seed.album_artist = None;
        seed.artwork_url = Some("https://example.test/cover.jpg".into());
        let mut sibling = seed.clone();
        sibling.id = "fixture:family-sibling".into();
        sibling.provider_id = "family-sibling".into();
        sibling.title = "Sibling".into();
        let mut incompatible = seed.clone();
        incompatible.id = "fixture:family-other-artist".into();
        incompatible.provider_id = "family-other-artist".into();
        incompatible.title = "Other Artist Track".into();
        incompatible.artist = "Other Artist".into();
        incompatible.album_artist = Some("Other Artist".into());
        incompatible.provenance = json!({"catalog":{"artists":[
            {"provider":"fixture","id":"other-id","name":"Other Artist"}
        ]}});
        store
            .save_library_tracks(&[seed.clone(), sibling, incompatible])
            .unwrap();

        assert_eq!(
            album_family_listing_ids(
                &crate::hooks::NoopStoreHooks,
                &store.lock_connection().unwrap(),
                &seed.id
            )
            .unwrap(),
            vec![seed.id]
        );
    }

    #[test]
    fn saved_album_family_groups_a_matching_known_album_id() {
        let (_dir, store) = db();
        let mut first = track("known-album-first");
        first.album_artist = None;
        first.artwork_url = Some("https://example.test/known-cover.jpg".into());
        first.provenance["recordingContext"] = json!({"albumId":"provider-album-1"});
        let mut second = first.clone();
        second.id = "fixture:known-album-second".into();
        second.provider_id = "known-album-second".into();
        second.title = "Second Track".into();
        store
            .save_library_tracks(&[first.clone(), second.clone()])
            .unwrap();

        let ids = album_family_listing_ids(
            &crate::hooks::NoopStoreHooks,
            &store.lock_connection().unwrap(),
            &first.id,
        )
        .unwrap();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&first.id));
        assert!(ids.contains(&second.id));
    }

    #[test]
    fn empty_library_album_search_preserves_legacy_null_filter_and_paging() {
        let (_dir, store) = db();
        {
            let conn = store.lock_connection().unwrap();
            for (id, payload) in [
                (
                    "album:a",
                    json!({"id":"album:a","kind":"album","name":"Àlbum","artist":"Artist"}),
                ),
                (
                    "album:b",
                    json!({"id":"album:b","kind":"album","name":"Bonus","artist":""}),
                ),
                (
                    "album:missing",
                    json!({"id":"album:missing","kind":"album","name":"Missing artist"}),
                ),
                (
                    "album:null",
                    json!({"id":"album:null","kind":"album","name":"Null artist","artist":null}),
                ),
            ] {
                conn.execute(
                    "INSERT INTO library_entities (id,kind,payload) VALUES (?1,'album',?2)",
                    params![id, payload.to_string()],
                )
                .unwrap();
            }
            conn.execute("UPDATE library_entity_state SET dirty=0", [])
                .unwrap();
        }

        let first = store
            .list_library_entities("album", None, "", 1, 0)
            .unwrap();
        let second = store
            .list_library_entities("album", None, "", 1, 1)
            .unwrap();
        assert_eq!((first.total, second.total), (2, 2));
        // Names sort with the shared collation: "Àlbum" files with the As, before "Bonus".
        assert_eq!(first.items[0].id, "album:a");
        assert_eq!(second.items[0].id, "album:b");
        let filtered = store
            .list_library_entities("album", None, "ÀLB", 5, 0)
            .unwrap();
        assert_eq!(filtered.total, 1);
        assert_eq!(filtered.items[0].id, "album:a");
    }

    #[test]
    fn spotify_cover_groups_saved_album_imports_with_varying_track_credits() {
        let (_dir, store) = db();
        let cover = "https://i.scdn.co/image/ab67616d00001e02111111111111111111111111";
        let imported = |id: &str, artist: &str| {
            let mut row = track(id);
            row.id = format!("spotify:{id}");
            row.provider = "spotify".into();
            row.artist = artist.into();
            row.album_artist = None;
            row.album = Some("Africanism Vol. 5".into());
            row.track_total = Some(2);
            row.artwork_url = Some(cover.into());
            row.provenance = json!({"sourceKind": "playlist", "captureProvider": "spotify"});
            row
        };
        let first = imported("first", "Africanism, Bob Sinclar, Catia Werneck");
        let second = imported("second", "Africanism, Moonlight Benjamin, Bob Sinclar");
        store
            .save_library_tracks(&[first.clone(), second.clone()])
            .unwrap();
        let load_albums = || {
            store
                .list_library_entities("album", None, "", 20, 0)
                .unwrap()
        };
        let albums = load_albums();
        assert_eq!(albums.total, 1);
        let group = &albums.items[0];
        assert!(group.id.starts_with("album:cover:spotify:"));
        assert_eq!(group.artist, "Africanism");
        assert_eq!(group.provider.as_deref(), Some("spotify"));
        assert_eq!(group.track_count, 2);
        assert_eq!(group.total_tracks, None);
        let scope = store.list_library_albums_for_track(&first.id).unwrap();
        assert_eq!(scope[0].entity.id, group.id);
        assert_eq!(scope[0].family_listing_id, None);

        let third = imported("third", "Africanism, Bob Sinclar, Jesús Fernández");
        let mut other_edition = imported("other-edition", "Other Artist");
        other_edition.artwork_url =
            Some("https://i.scdn.co/image/ab67616d00001e02222222222222222222222222".into());
        store
            .save_library_tracks(&[third.clone(), other_edition])
            .unwrap();
        assert_eq!(load_albums().total, 2);
        let members = store
            .list_library_entity_tracks(
                &group.id,
                "",
                "sourceOrder",
                false,
                "all",
                None,
                None,
                20,
                0,
            )
            .unwrap();
        assert_eq!(members.total, 3);
        assert_eq!(
            members
                .tracks
                .iter()
                .map(|row| (&row.id, &row.artist))
                .collect::<Vec<_>>(),
            vec![
                (&first.id, &first.artist),
                (&second.id, &second.artist),
                (&third.id, &third.artist)
            ]
        );
    }

    #[test]
    fn spotify_album_cover_defers_to_known_edition_ids() {
        let (_dir, store) = db();
        let imported = |id: &str, artist: &str, album_id: Option<&str>| {
            let mut row = track(id);
            row.id = format!("spotify:{id}");
            row.provider = "spotify".into();
            row.artist = artist.into();
            row.album_artist = None;
            row.album = Some("Ahora".into());
            row.artwork_url =
                Some("https://i.scdn.co/image/ab67616d00001e02333333333333333333333333".into());
            row.provenance = json!({"remoteCatalog": {"albumId": album_id}});
            row
        };
        let legacy = imported("legacy", "Reik, Maluma", None);
        let first = imported("first", "Reik, Ozuna, Wisin", Some("first-album-id"));
        store.save_library_tracks(&[legacy.clone(), first]).unwrap();
        let load_albums = || {
            store
                .list_library_entities("album", None, "", 20, 0)
                .unwrap()
        };
        let albums = load_albums();
        assert_eq!(albums.total, 1);
        assert_eq!(
            albums.items[0].provider_id.as_deref(),
            Some("first-album-id")
        );
        assert_eq!(albums.items[0].track_count, 2);

        let conflicting = imported(
            "other-edition",
            "Reik, Ozuna, Wisin",
            Some("other-album-id"),
        );
        store.save_library_tracks(&[conflicting]).unwrap();
        let albums = load_albums();
        assert_eq!(albums.total, 3);
        assert!(albums.items.iter().all(|album| album.track_count == 1));
        assert_eq!(
            store.list_library_albums_for_track(&legacy.id).unwrap()[0]
                .entity
                .provider_id,
            None
        );
    }

    #[test]
    fn edition_projection_uses_bandcamp_pages_and_bounded_cover_evidence() {
        let (_dir, store) = db();
        let mut bandcamp = track("bandcamp-one");
        bandcamp.id = "bandcamp:bandcamp-one".into();
        bandcamp.provider = "bandcamp".into();
        bandcamp.artist = "First Performer".into();
        bandcamp.album = Some("Shared Album".into());
        bandcamp.album_artist = Some("Album Artist".into());
        bandcamp.provenance["importMetadata"] =
            json!({"albumUrl": "https://band.bandcamp.com/album/shared?from=share"});
        let mut bandcamp_other = bandcamp.clone();
        bandcamp_other.id = "bandcamp:bandcamp-two".into();
        bandcamp_other.provider_id = "bandcamp-two".into();
        bandcamp_other.artist = "Second Performer".into();
        bandcamp_other.provenance["importMetadata"]["albumUrl"] =
            json!("https://band.bandcamp.com/album/shared#tracks");
        let mut same_name_other_edition = bandcamp_other.clone();
        same_name_other_edition.id = "bandcamp:bandcamp-edition".into();
        same_name_other_edition.provider_id = "bandcamp-edition".into();
        same_name_other_edition.provenance["importMetadata"]["albumUrl"] =
            json!("https://band.bandcamp.com/album/shared-2026");

        let mut label_track = track("catalog-one");
        label_track.id = "beatport:catalog-one".into();
        label_track.provider = "beatport".into();
        label_track.album = Some("Label Release".into());
        label_track.artist = "Original Performer".into();
        label_track.catalog_number = Some("LABEL312".into());
        label_track.label = Some("Label".into());
        label_track.artwork_url = Some("https://fixture.example/cover.jpg".into());
        let mut label_other = label_track.clone();
        label_other.id = "beatport:catalog-two".into();
        label_other.provider_id = "catalog-two".into();
        label_other.artist = "Another Performer".into();

        let mut video = track("video-one");
        video.id = "youtube:video-one".into();
        video.provider = "youtube".into();
        video.artist = "One Video Artist".into();
        video.album = Some("Video Album".into());
        video.album_artist = None;
        video.artwork_url = Some("https://yt3.googleusercontent.com/channel-avatar".into());
        let mut video_other = video.clone();
        video_other.id = "youtube:video-two".into();
        video_other.provider_id = "video-two".into();
        video_other.artist = "Another Video Artist".into();
        store
            .save_library_tracks(&[
                bandcamp.clone(),
                bandcamp_other,
                same_name_other_edition,
                label_track.clone(),
                label_other,
                video,
                video_other,
            ])
            .unwrap();

        let page = store
            .list_library_entities("album", None, "", 20, 0)
            .unwrap();
        assert_eq!(page.total, 5);
        assert_eq!(
            page.items
                .iter()
                .filter(|album| album.name == "Video Album")
                .count(),
            2
        );
        let album = &store.list_library_albums_for_track(&bandcamp.id).unwrap()[0].entity;
        assert_eq!(album.artist, "Album Artist");
        assert_eq!(album.track_count, 2);
        assert_eq!(
            album.source_url.as_deref(),
            Some("https://band.bandcamp.com/album/shared")
        );
        let label_album = &store
            .list_library_albums_for_track(&label_track.id)
            .unwrap()[0]
            .entity;
        assert_eq!(label_album.track_count, 2);
        assert_eq!(label_album.total_tracks, None);
    }

    #[test]
    fn musicbrainz_recording_search_preserves_ordered_artist_boundaries() {
        let mut row = track("recording");
        row.provider = "musicbrainz".into();
        row.artist = "Earth, Wind & Fire, Guest Alias".into();
        row.provenance = json!({
            "catalog": {
                "provider": "musicbrainz",
                "recordingId": "recording",
                "verified": true,
                "artistCredit": ["Earth, Wind & Fire", "Guest Alias"],
                "artists": [
                    {"name": "Earth, Wind & Fire", "provider": "musicbrainz", "id": "10000000-0000-0000-0000-000000000001"},
                    {"name": "Guest Artist", "provider": "musicbrainz", "id": "10000000-0000-0000-0000-000000000002"}
                ]
            }
        });
        let entries = track_entities(&row);
        let names = entries
            .iter()
            .filter(|entry| entry.kind == "artist")
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["Earth, Wind & Fire", "Guest Alias"]);
        assert!(artist_combination(&row, &entries).is_some());

        row.artist = "Earth, Wind & Fire with Guest Alias".into();
        let credits = &mut row.provenance["catalog"]["artists"];
        credits[0]["joinPhrase"] = json!(" with ");
        credits[1]["joinPhrase"] = json!("");
        credits[1]["name"] = json!("Guest Alias");
        credits[1]["canonicalName"] = json!("Guest Artist");
        let entries = track_entities(&row);
        assert_eq!(
            artist_combination(&row, &entries).unwrap().name,
            "Earth, Wind & Fire, Guest Alias"
        );
        row.provenance["catalog"]["artists"][1]["role"] = json!("composer");
        assert!(musicbrainz_catalog_artist_credits(&row).is_none());

        row.artist = "Manual Performer".into();
        row.provenance["manualFields"]["artist"] = json!(true);
        let entries = track_entities(&row);
        assert!(entries.iter().any(|entry| entry.name == "Manual Performer"));
        assert!(artist_combination(&row, &entries).is_none());
    }

    #[test]
    fn feature_credit_parsing_keeps_utf8_boundaries() {
        let mut featuring = track("unicode-feature");
        featuring.title = "Sóng (feat. BH)".into();
        featuring.artist = "Beyoncé, Earth, Wind & Fire, BH".into();
        featuring.album_artist = None;
        assert_eq!(
            inferred_album_artist(&featuring),
            "Beyoncé, Earth, Wind & Fire"
        );
    }

    #[test]
    fn library_credit_correction_retains_atomic_names_and_preserves_source_proof() {
        let (_dir, store) = db();
        let mut original = track("combined-credit");
        original.artist = "A & Friends and Guest".into();
        original.provenance = json!({
            "artistCredits": [{"name": original.artist, "role": "artist"}]
        });
        store.save_library_tracks(&[original.clone()]).unwrap();

        let credits = [("A & Friends", "artist"), ("Guest", "featured")]
            .into_iter()
            .map(|(name, role)| LibraryArtistCredit {
                name: name.to_owned(),
                role: role.to_owned(),
            })
            .collect();
        let updated = store
            .update_library_artist_credits(&original.id, credits)
            .unwrap();
        assert_eq!(updated.artist, original.artist);
        assert_eq!(
            updated.provenance["artistCredits"],
            original.provenance["artistCredits"]
        );
        let cards = store
            .list_library_entities("artist", None, "", 10, 0)
            .unwrap();
        let names = cards
            .items
            .iter()
            .map(|item| item.name.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(
            names,
            std::collections::BTreeSet::from(["A & Friends", "Guest"])
        );

        store
            .update_library_artist_credits(&original.id, Vec::new())
            .unwrap();
        let cards = store
            .list_library_entities("artist", None, "", 10, 0)
            .unwrap();
        assert_eq!(cards.total, 1);
        assert_eq!(cards.items[0].name, original.artist);
    }

    #[test]
    fn artist_grouping_combines_saved_credit_membership_without_splitting_single_acts() {
        let (_dir, store) = db();
        let spotify = |id: &str, artist: &str, artists: Option<Value>| {
            let mut row = track(id);
            row.id = format!("spotify:{id}");
            row.provider = "spotify".into();
            row.artist = artist.into();
            row.provenance = json!({
                "catalog": {"provider": "spotify", "providerId": id, "verified": true},
                "remoteCatalog": {"artist": artist},
            });
            if let Some(artists) = artists {
                row.provenance["catalog"]["artistCount"] = json!(artists.as_array().unwrap().len());
                row.provenance["catalog"]["artists"] = artists;
            }
            row
        };
        let joint = "Nipsey Hussle, Bino Rideaux";
        let structured = spotify(
            "structured",
            joint,
            Some(json!([
                {"name": "Nipsey Hussle", "provider": "spotify", "id": "AAAAAAAAAAAAAAAAAAAAAA"},
                {"name": "Bino Rideaux", "provider": "spotify", "id": "BBBBBBBBBBBBBBBBBBBBBB"}
            ])),
        );
        let legacy = spotify("legacy", joint, None);
        let older_joint = spotify("older", "Mustard, Nipsey Hussle", None);
        assert_eq!(
            legacy_spotify_artist_names(
                &older_joint,
                &std::collections::HashSet::from(["nipsey hussle".into()]),
                &std::collections::HashSet::from(["nipsey hussle".into()]),
                &HashMap::new(),
            ),
            Some(vec!["Mustard", "Nipsey Hussle"])
        );
        let solo = spotify("solo", "Nipsey Hussle", None);
        let band = spotify(
            "band",
            "Earth, Wind & Fire",
            Some(
                json!([{"name": "Earth, Wind & Fire", "provider": "spotify", "id": "CCCCCCCCCCCCCCCCCCCCCC"}]),
            ),
        );
        store
            .save_library_tracks(&[structured.clone(), legacy.clone(), solo, band])
            .unwrap();

        let people = store
            .list_library_entities("artist", None, "", 200, 0)
            .unwrap();
        assert_eq!(people.total, 3);
        assert_eq!(
            people
                .items
                .iter()
                .map(|entry| (entry.name.as_str(), entry.track_count))
                .collect::<Vec<_>>(),
            vec![
                ("Bino Rideaux", 2),
                ("Earth, Wind & Fire", 1),
                ("Nipsey Hussle", 3)
            ]
        );
        let filtered = store
            .list_library_entities("artist", None, "nipsey", 200, 0)
            .unwrap();
        assert_eq!(filtered.total, 1);
        assert_eq!(filtered.items[0].name, "Nipsey Hussle");
        let member_tracks = store
            .list_library_entity_tracks(
                &filtered.items[0].id,
                "",
                "sourceOrder",
                false,
                "all",
                None,
                None,
                10,
                0,
            )
            .unwrap();
        assert_eq!(member_tracks.total, 3);
        assert!(member_tracks
            .tracks
            .iter()
            .any(|track| track.id == structured.id));
        assert!(member_tracks
            .tracks
            .iter()
            .any(|track| track.id == legacy.id));
        let combinations = store
            .list_library_entities_by_source(
                "artist",
                None,
                "Nipsey",
                None,
                None,
                "name",
                false,
                1,
                0,
                ArtistGrouping::Credited,
                Some("spotify"),
                None,
            )
            .unwrap();
        assert_eq!(combinations.total, 1);
        let combination = &combinations.items[0];
        assert!(combination.id.starts_with(ARTIST_COMBINATION_PREFIX));
        assert_eq!(combination.name, joint);
        assert_eq!(combination.track_count, 2);
        let tracks = store
            .list_library_entity_tracks(
                &combination.id,
                "",
                "sourceOrder",
                false,
                "all",
                None,
                None,
                10,
                0,
            )
            .unwrap();
        assert_eq!(
            tracks
                .tracks
                .into_iter()
                .map(|track| track.id)
                .collect::<std::collections::BTreeSet<_>>(),
            std::collections::BTreeSet::from([structured.id, legacy.id])
        );
        let albums = store
            .list_library_entities("album", Some(&combination.id), "", 200, 0)
            .unwrap();
        assert_eq!(albums.total, combination.album_count);
        assert!(albums.total > 0);
    }

    #[test]
    fn linked_artist_card_uses_the_dominant_verified_credit_label_and_keeps_membership() {
        let (_dir, store) = db();
        let musicbrainz_id = "123e4567-e89b-12d3-a456-426614174000";
        let spotify_id = "AAAAAAAAAAAAAAAAAAAAAA";
        let mut older = track("older");
        older.id = "musicbrainz:older".into();
        older.provider = "musicbrainz".into();
        older.artist = "Nipsey Hustle".into();
        older.provenance = json!({"catalog":{
            "provider":"musicbrainz","recordingId":"older","verified":true,
            "artistCredit":["Nipsey Hustle"],
            "artists":[{"provider":"musicbrainz","id":musicbrainz_id}]
        }});
        let spotify = |id: &str, featured: bool| {
            let mut row = track(id);
            row.id = format!("spotify:{id}");
            row.provider = "spotify".into();
            row.artist = if featured {
                "Nipsey Hussle, Bino Rideaux"
            } else {
                "Nipsey Hussle"
            }
            .into();
            let mut credits =
                vec![json!({"name":"Nipsey Hussle","provider":"spotify","id":spotify_id})];
            if featured {
                credits.push(json!({"name":"Bino Rideaux","provider":"spotify","id":"BBBBBBBBBBBBBBBBBBBBBB"}));
            }
            row.provenance = json!({"catalog":{"provider":"spotify","providerId":id,"verified":true,"artistCount":credits.len(),"artists":credits}});
            row
        };
        store
            .link_library_entities(
                "artist",
                "musicbrainz",
                musicbrainz_id,
                "spotify",
                spotify_id,
            )
            .unwrap();
        store
            .save_library_tracks(&[
                older,
                spotify("solo", false),
                spotify("collaboration", true),
            ])
            .unwrap();
        let artists = store
            .list_library_entities("artist", None, "nipsey", 10, 0)
            .unwrap();
        assert_eq!(artists.total, 1);
        let artist = &artists.items[0];
        assert_eq!(artist.name, "Nipsey Hussle");
        assert_eq!(artist.track_count, 3);
        assert_eq!(artist.aliases.len(), 2);
        assert_eq!(
            store
                .list_library_entity_tracks(
                    &artist.id,
                    "",
                    "sourceOrder",
                    false,
                    "all",
                    None,
                    None,
                    10,
                    0
                )
                .unwrap()
                .total,
            3
        );
    }

    #[test]
    fn artist_combinations_exclude_non_performer_credits() {
        let mut solo = track("solo-with-remix-credit");
        solo.provenance["artistCredits"] = json!([
            {"name": "Main Artist", "role": "Main"},
            {"name": "Brian Eno", "role": "Remix"}
        ]);
        let entries = track_entities(&solo);
        assert!(entries.iter().any(|entry| entry.name == "Brian Eno"));
        assert!(artist_combination(&solo, &entries).is_none());
    }

    #[test]
    fn captured_catalog_credits_create_individual_artists_and_preserve_atomic_names() {
        for provider in ["beatport", "traxsource"] {
            let (_dir, store) = db();
            let mut captured = track("collaboration");
            captured.provider = provider.into();
            captured.id = format!("{provider}:collaboration");
            captured.artist = "&ME, Earth, Wind & Fire, 19:26".into();
            captured.provenance = json!({"browserImport":true,"captureProvider":provider,"artistCredits":[
                {"name":"&ME","providerId":"123","role":"artist"},
                {"name":"Earth, Wind & Fire","providerId":"456","role":"artist"},
                {"name":"19:26","providerId":"789","role":"artist"}
            ]});
            store.save_library_tracks(&[captured.clone()]).unwrap();
            let page = store
                .list_library_entities("artist", None, "", 200, 0)
                .unwrap();
            assert_eq!(page.total, 3);
            for (name, id) in [
                ("&ME", "123"),
                ("Earth, Wind & Fire", "456"),
                ("19:26", "789"),
            ] {
                let artist = page
                    .items
                    .iter()
                    .find(|artist| artist.name == name)
                    .unwrap();
                assert_eq!(artist.provider.as_deref(), Some(provider));
                assert_eq!(artist.provider_id.as_deref(), Some(id));
                assert_eq!(artist.track_count, 1);
                let tracks = store
                    .list_library_entity_tracks(
                        &artist.id,
                        "",
                        "sourceOrder",
                        false,
                        "all",
                        None,
                        None,
                        200,
                        0,
                    )
                    .unwrap();
                assert_eq!(tracks.total, 1);
            }
            assert_eq!(
                store.get_track(&captured.id).unwrap().unwrap().artist,
                captured.artist
            );
        }
    }

    #[test]
    fn uploader_attribution_never_creates_artist_cards_but_independent_credits_and_manual_names_do()
    {
        let mut upload = track("uploaded-video");
        upload.provider = "youtube".into();
        upload.artist = "Concert Uploads".into();
        upload.album = None;
        upload.provenance =
            json!({"captureProvider":"youtube","importMetadata":{"channelName":"Concert Uploads"}});
        assert!(track_entities(&upload).is_empty());
        upload.provenance = json!({"captureProvider":"youtube","rawCaptures":[{"metadata":{"channelName":"Concert Uploads"}}]});
        assert!(track_entities(&upload).is_empty());
        upload.provenance["artistCredits"] = json!([{"name":"Actual Performer","role":"artist","artist":{"provider":"musicbrainz","id":"performer-id"}}]);
        let artists = track_entities(&upload);
        assert_eq!(artists.len(), 1);
        assert_eq!(artists[0].name, "Actual Performer");
        upload.provenance["manualFields"] = json!({"artist":true});
        assert_eq!(track_entities(&upload)[0].name, "Concert Uploads");
    }

    #[test]
    fn artist_projection_rejects_unverified_title_and_numeric_filename_guesses() {
        for (id, artist) in [
            ("filename-index", "01"),
            ("peer-big-thief", "044.BigThief"),
            ("peer-range", "1-10"),
            ("peer-numbered-band", "1.10.BigThief"),
        ] {
            let mut peer_filename_artist = track(id);
            peer_filename_artist.provider = "slskd".into();
            peer_filename_artist.album = None;
            peer_filename_artist.artist = artist.into();
            peer_filename_artist.provenance = json!({
                "artistSource": "filename",
                "identity": "unverified peer filename",
                "sourceProvider": "slskd",
                "manualMetadata": {},
                "audioCandidate": {"provider": "slskd"}
            });
            assert!(
                track_entities(&peer_filename_artist)
                    .iter()
                    .all(|entity| entity.kind != "artist"),
                "unverified peer filename artist {artist:?} must not become a Library artist"
            );
        }

        let mut title_inference = track("title-inference");
        title_inference.album = None;
        title_inference.artist = "\"500 Miles\"".into();
        title_inference.provenance = json!({
            "sourceKind": "audioSearch",
            "artistSource": "inferred_from_title",
            "identity": "unverified source search result"
        });
        assert!(track_entities(&title_inference)
            .iter()
            .all(|entity| entity.kind != "artist"));

        let mut playlist_title = track("playlist-title");
        playlist_title.album = None;
        playlist_title.artist = "06 Miami 2017 (Billy Joel Cover)".into();
        playlist_title.provenance = json!({
            "sourceKind": "audioSearch",
            "identity": "unverified playlist audio source"
        });
        assert!(track_entities(&playlist_title)
            .iter()
            .all(|entity| entity.kind != "artist"));
    }

    #[test]
    fn peer_filename_artist_filter_keeps_saved_rows_and_trusted_artist_evidence() {
        use sha2::Digest;
        let (_dir, store) = db();
        let mut peer_rows = Vec::new();
        for (id, artist) in [
            ("ordinal-big-thief", "044.BigThief"),
            ("ordinal-range", "1-10"),
            ("ordinal-big-thief-album", "1.10.BigThief"),
        ] {
            let mut row = track(id);
            row.provider = "slskd".into();
            row.provider_id = format!("{:x}", sha2::Sha256::digest(id.as_bytes()));
            row.id = format!("slskd:{}", row.provider_id);
            row.artist = artist.into();
            row.provenance = json!({
                "artistSource": "filename",
                "identity": "unverified peer filename",
                "sourceProvider": "slskd",
                "audioCandidate": {"provider": "slskd", "source": {"kind": "soulseek"}}
            });
            peer_rows.push(row);
        }
        store.save_library_tracks(&peer_rows).unwrap();
        let raw_metadata = || {
            let conn = rusqlite::Connection::open_with_flags(
                _dir.path().join("library.sqlite"),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            let mut stmt = conn.prepare("SELECT l.id,l.metadata,r.manual_metadata FROM catalog_listings l JOIN recordings r ON r.id=l.recording_id ORDER BY l.id").unwrap();
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            rows
        };
        let raw_before = raw_metadata();

        let saved_rows = store.list_tracks("library", None).unwrap();
        assert_eq!(saved_rows.len(), peer_rows.len(), "tracks remain saved");
        for expected in &peer_rows {
            let saved = saved_rows.iter().find(|row| row.id == expected.id).unwrap();
            assert_eq!(
                saved.artist, expected.artist,
                "raw artist metadata is unchanged"
            );
            let mut effective_provenance = expected.provenance.clone();
            effective_provenance["manualFields"] = json!({});
            assert_eq!(
                saved.provenance, effective_provenance,
                "effective read retains provenance and the existing empty manual-field marker"
            );
        }
        assert_eq!(
            store
                .list_library_entities("artist", None, "", 200, 0)
                .unwrap()
                .total,
            0,
            "unverified filename-only artist labels are omitted from the Library projection",
        );
        assert_eq!(
            raw_metadata(),
            raw_before,
            "projection reads leave raw and manual metadata unchanged"
        );

        let mut manual = track("manual-4-non-blondes");
        manual.provider = "slskd".into();
        manual.artist = "4NonBlondes".into();
        manual.provenance = json!({
            "artistSource": "filename",
            "identity": "unverified peer filename",
            "sourceProvider": "slskd",
            "manualFields": {"artist": true}
        });
        let manual_entity = track_entities(&manual)
            .into_iter()
            .find(|entity| entity.kind == "artist")
            .expect("manual artist override is trusted");
        assert_eq!(manual_entity.name, "4NonBlondes");

        let mut manual_numbered = track("manual-numbered-artist");
        manual_numbered.provider = "slskd".into();
        manual_numbered.artist = "1-10".into();
        manual_numbered.provenance = json!({
            "artistSource": "filename",
            "identity": "unverified peer filename",
            "sourceProvider": "slskd",
            "manualFields": {"artist": true}
        });
        let numbered_entity = track_entities(&manual_numbered)
            .into_iter()
            .find(|entity| entity.kind == "artist")
            .expect("manual numbered artist remains visible");
        assert_eq!(numbered_entity.name, "1-10");

        let mut catalog = track("catalog-16bl");
        catalog.provider = "slskd".into();
        catalog.artist = "16BL".into();
        catalog.provenance = json!({
            "artistSource": "filename",
            "identity": "unverified peer filename",
            "sourceProvider": "slskd",
            "catalog": {"artist": {"provider": "musicbrainz", "id": "16bl-id"}}
        });
        let catalog_entity = track_entities(&catalog)
            .into_iter()
            .find(|entity| entity.kind == "artist")
            .expect("catalog-backed artist identity is trusted");
        assert_eq!(catalog_entity.name, "16BL");
        assert_eq!(catalog_entity.provider_id.as_deref(), Some("16bl-id"));

        let mut structured = track("structured-21-savage");
        structured.provider = "slskd".into();
        structured.artist = "filename guess".into();
        structured.provenance = json!({
            "artistSource": "filename",
            "identity": "unverified peer filename",
            "sourceProvider": "slskd",
            "artistCredits": [{
                "name": "21Savage",
                "artist": {"provider": "musicbrainz", "id": "21savage-id"}
            }]
        });
        let structured_entity = track_entities(&structured)
            .into_iter()
            .find(|entity| entity.kind == "artist")
            .expect("structured catalog credit is projected independently of the filename guess");
        assert_eq!(structured_entity.name, "21Savage");
        assert_eq!(
            structured_entity.provider_id.as_deref(),
            Some("21savage-id")
        );
    }

    #[test]
    fn artist_projection_keeps_numeric_and_composite_names_with_explicit_evidence() {
        let mut manual_numeric_name = track("manual-numeric-name");
        manual_numeric_name.album = None;
        manual_numeric_name.artist = "01".into();
        manual_numeric_name.provenance =
            json!({"artistSource":"filename","manualFields":{"artist":true}});
        let artist = track_entities(&manual_numeric_name)
            .into_iter()
            .find(|entity| entity.kind == "artist")
            .expect("manual numeric stage name remains visible");
        assert_eq!(artist.name, "01");

        let mut credited_numeric_name = track("credited-numeric-name");
        credited_numeric_name.album = None;
        credited_numeric_name.artist = "Fallback".into();
        credited_numeric_name.provenance = json!({
            "artistCredits":[{"name":"10","artist":{"provider":"musicbrainz","id":"numeric-stage"}}]
        });
        let credited = track_entities(&credited_numeric_name)
            .into_iter()
            .find(|entity| entity.kind == "artist")
            .expect("provider-backed numeric credit remains visible");
        assert_eq!(credited.name, "10");
        assert_eq!(credited.provider_id.as_deref(), Some("numeric-stage"));

        let mut composite_band = track("composite-band");
        composite_band.album = None;
        composite_band.artist = "Earth, Wind & Fire".into();
        composite_band.provenance = json!({"manualFields":{"artist":true}});
        let band = track_entities(&composite_band)
            .into_iter()
            .find(|entity| entity.kind == "artist")
            .expect("atomic composite band credit remains visible");
        assert_eq!(band.name, "Earth, Wind & Fire");
    }

    #[test]
    fn discogs_placeholder_artist_id_does_not_split_a_valid_credit_identity() {
        let (_dir, store) = db();
        let mut credited = track("discogs-placeholder-credit");
        credited.artist = "Unknown artist".into();
        credited.provenance = json!({
            "artistCredits":[
                {"name":"Gillian Welch","role":"Artist","artist":{"provider":"discogs","id":"255403"}},
                {"name":"Gillian Welch","role":"Written By","artist":{"provider":"discogs","id":"0"}}
            ]
        });
        store.save_library_tracks(&[credited.clone()]).unwrap();

        let artists = store
            .list_library_entities("artist", None, "", 200, 0)
            .unwrap();
        assert_eq!(artists.total, 1);
        let artist = &artists.items[0];
        assert_eq!(artist.name, "Gillian Welch");
        assert_eq!(artist.provider.as_deref(), Some("discogs"));
        assert_eq!(artist.provider_id.as_deref(), Some("255403"));
        assert_eq!(artist.track_count, 1);
        assert_eq!(artist.album_count, 1);

        let albums = store
            .list_library_entities("album", Some(&artist.id), "", 200, 0)
            .unwrap();
        assert_eq!(
            albums.total, 1,
            "the valid performer keeps album membership"
        );

        let conn = store.lock_connection().unwrap();
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM library_entities WHERE id='artist:ref:discogs:0'",
                [],
                |row| row.get::<_, usize>(0),
            )
            .unwrap(),
            0,
            "placeholder Discogs ID 0 must not create an artist identity",
        );
        let stored: String = conn
            .query_row(
                "SELECT metadata FROM catalog_listings WHERE id=?1",
                [&credited.id],
                |row| row.get(0),
            )
            .unwrap();
        let stored_track: Track = decode(stored).unwrap();
        assert_eq!(
            stored_track.provenance["artistCredits"][1]["role"],
            "Written By"
        );
        assert_eq!(
            stored_track.provenance["artistCredits"][1]["artist"]["id"],
            "0"
        );
    }

    #[test]
    fn manual_artist_override_replaces_stale_credits_and_survives_projection_upgrade() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite");
        let store = Store::open_for_test(&path).unwrap();
        let mut edited = track("manual-artist-overrides-credits");
        edited.artist = "Catalog Artist".into();
        edited.provenance = json!({
            "artist":{"provider":"discogs","id":"255403"},
            "artistCredits": [
                {"name":"Catalog Artist","role":"Artist","artist":{"provider":"discogs","id":"255403"}},
                {"name":"Guest Artist","role":"Artist","artist":{"provider":"discogs","id":"31262"}}
            ]
        });
        store.save_library_tracks(&[edited.clone()]).unwrap();

        edited.artist = "User Chosen Artist".into();
        let edited = store.update_track(&edited).unwrap();
        assert_eq!(edited.provenance["manualFields"]["artist"], true);
        let artists = store
            .list_library_entities("artist", None, "", 200, 0)
            .unwrap();
        assert_eq!(artists.total, 1);
        assert_eq!(artists.items[0].name, "User Chosen Artist");
        assert!(artists.items[0].provider.is_none());
        assert!(artists.items[0].provider_id.is_none());

        let mut structured = track("structured-multiple-credits-remain");
        structured.provenance = json!({"artistCredits":[
            {"name":"Earth, Wind & Fire","role":"Artist","artist":{"provider":"discogs","id":"atomic-band"}},
            {"name":"Guest Vocalist","role":"Artist","artist":{"provider":"discogs","id":"guest-vocalist"}}
        ]});
        let projected = track_entities(&structured)
            .into_iter()
            .filter(|entry| entry.kind == "artist")
            .map(|entry| entry.name)
            .collect::<Vec<_>>();
        assert_eq!(
            projected,
            vec!["Earth, Wind & Fire".to_owned(), "Guest Vocalist".to_owned()]
        );
        store.save_library_tracks(&[structured]).unwrap();

        let mut cleared = track("manual-empty-artist");
        cleared.artist.clear();
        cleared.provenance = json!({
            "manualFields":{"artist":true},
            "artistCredits":[{"name":"Stale Catalog Artist","artist":{"provider":"discogs","id":"stale"}}]
        });
        assert!(track_entities(&cleared)
            .into_iter()
            .all(|entry| entry.kind != "artist"));

        {
            let conn = store.lock_connection().unwrap();
            conn.execute("UPDATE library_entity_state SET dirty=0", [])
                .unwrap();
            conn.execute(
                "UPDATE library_entity_projection_revision SET revision=2 WHERE id=1",
                [],
            )
            .unwrap();
        }
        drop(store);

        let upgraded = Store::open_for_test(&path).unwrap();
        let upgraded_artists = upgraded
            .list_library_entities("artist", None, "", 200, 0)
            .unwrap()
            .items
            .into_iter()
            .map(|entry| entry.name)
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(
            upgraded_artists,
            [
                "Earth, Wind & Fire".to_owned(),
                "Guest Vocalist".to_owned(),
                "User Chosen Artist".to_owned()
            ]
            .into_iter()
            .collect(),
            "revision 2 projections must rebuild with the manual artist value",
        );
        drop(upgraded);

        let reopened = Store::open_for_test(&path).unwrap();
        assert_eq!(
            reopened
                .list_library_entities("artist", None, "", 200, 0)
                .unwrap()
                .total,
            3,
            "the upgraded projection must remain clean and idempotent",
        );
    }

    #[test]
    fn projection_revision_rebuilds_clean_old_artist_rows_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite");
        let mut old_track = track("old-filename-artist");
        old_track.album = None;
        old_track.artist = "01".into();
        old_track.provenance = json!({
            "artistSource": "filename",
            "identity": "unverified peer filename"
        });

        {
            let store = Store::open_for_test(&path).unwrap();
            store.save_library_tracks(&[old_track.clone()]).unwrap();
            let stale_artist = entity("artist", "01", &old_track, None, None)
                .validate()
                .unwrap();
            let conn = store.lock_connection().unwrap();
            conn.execute(
                "INSERT INTO library_entities(id,kind,payload) VALUES(?1,'artist',?2)",
                params![stale_artist.id, encode(&stale_artist).unwrap()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO library_entity_tracks(entity_id,listing_id,position) VALUES(?1,?2,1)",
                params![stale_artist.id, old_track.id],
            )
            .unwrap();
            // Model a clean projection built by the prior evaluator.
            conn.execute("UPDATE library_entity_state SET dirty=0", [])
                .unwrap();
            conn.execute(
                "UPDATE library_entity_projection_revision SET revision=0 WHERE id=1",
                [],
            )
            .unwrap();
        }

        let reopened = Store::open_for_test(&path).unwrap();
        {
            let conn = reopened.lock_connection().unwrap();
            assert_eq!(
                conn.query_row(
                    "SELECT dirty FROM library_entity_state WHERE id=1",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
                1,
                "a clean projection from an older evaluator must be rebuilt",
            );
        }
        assert_eq!(
            reopened
                .list_library_entities("artist", None, "", 200, 0)
                .unwrap()
                .total,
            0,
            "the weak filename-derived artist should disappear during rebuild",
        );
        drop(reopened);

        let reopened_again = Store::open_for_test(&path).unwrap();
        let conn = reopened_again.lock_connection().unwrap();
        assert_eq!(
            conn.query_row(
                "SELECT dirty FROM library_entity_state WHERE id=1",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
            0,
            "the current evaluator revision must not dirty the projection on every open",
        );
    }

    #[test]
    fn saved_groups_exclude_cached_tracks_and_follow_edits_and_cleanup() {
        let (_dir, store) = db();
        let cached = track("cached");
        store.cache_track(&cached).unwrap();
        assert_eq!(
            store
                .list_library_entities("album", None, "", 200, 0)
                .unwrap()
                .total,
            0
        );
        let saved = track("saved");
        store.save_library_tracks(&[saved.clone()]).unwrap();
        let albums = store
            .list_library_entities("album", None, "", 200, 0)
            .unwrap();
        assert_eq!(albums.total, 1);
        assert_eq!(albums.items[0].track_count, 1);
        assert_eq!(
            store
                .list_library_entities_by_source(
                    "album",
                    None,
                    "",
                    None,
                    None,
                    "name",
                    false,
                    200,
                    0,
                    ArtistGrouping::Individual,
                    Some("__metadata__"),
                    None
                )
                .unwrap()
                .total,
            1
        );
        {
            let conn = store.lock_connection().unwrap();
            conn.execute(
                "UPDATE catalog_listings SET sort_projection_revision=sort_projection_revision",
                [],
            )
            .unwrap();
            assert_eq!(
                conn.query_row(
                    "SELECT dirty FROM library_entity_state WHERE id=1",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
                0
            );
        }
        let mut edited = saved.clone();
        edited.album = Some("Renamed album".into());
        store.update_track(&edited).unwrap();
        let albums = store
            .list_library_entities("album", None, "", 200, 0)
            .unwrap();
        assert_eq!(albums.items[0].name, "Renamed album");
        store
            .lock_connection()
            .unwrap()
            .execute("UPDATE catalog_listings SET in_library=0", [])
            .unwrap();
        assert_eq!(
            store
                .list_library_entities("artist", None, "", 200, 0)
                .unwrap()
                .total,
            0
        );
    }

    #[test]
    fn explicit_artist_survives_restart_and_unsaving_keeps_saved_music() {
        let (dir, store) = db();
        let t = track("one");
        let artist = entity(
            "artist",
            "Main Artist",
            &t,
            Some("spotify"),
            Some("artist-1"),
        );
        let artist = store.save_library_artist(artist).unwrap();
        assert_eq!(
            store
                .list_library_entities("artist", None, "", 200, 0)
                .unwrap()
                .items[0]
                .track_count,
            0
        );
        store.save_library_tracks(&[t]).unwrap();
        let page = store
            .list_library_entities("artist", None, "", 200, 0)
            .unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].track_count, 1);
        drop(store);
        let reopened = Store::open_for_test(&dir.path().join("library.sqlite")).unwrap();
        assert!(
            reopened
                .list_library_entities("artist", None, "", 200, 0)
                .unwrap()
                .items[0]
                .explicitly_saved
        );
        reopened.remove_library_entity_save(&artist.id).unwrap();
        let page = reopened
            .list_library_entities("artist", None, "", 200, 0)
            .unwrap();
        assert_eq!(page.items[0].track_count, 1);
        assert!(!page.items[0].explicitly_saved);
    }

    #[test]
    fn complete_album_save_is_atomic_and_unsaving_preserves_tracks() {
        let (_dir, store) = db();
        let one = track("one");
        let mut album = entity("album", "Album", &one, Some("spotify"), Some("album-1"));
        album.total_tracks = Some(2);
        assert!(store
            .save_library_album(album.clone(), vec![one.clone()], 2)
            .is_err());
        assert_eq!(store.list_tracks("library", None).unwrap().len(), 0);
        let mut invalid = track("bad");
        invalid.id = "invalid".into();
        assert!(store
            .save_library_album(album.clone(), vec![one.clone(), invalid], 2)
            .is_err());
        assert_eq!(store.list_tracks("library", None).unwrap().len(), 0);
        let saved = store
            .save_library_album(album, vec![one, track("two")], 2)
            .unwrap();
        let albums = store
            .list_library_entities("album", None, "", 200, 0)
            .unwrap();
        assert_eq!(albums.total, 1);
        assert_eq!(albums.items[0].id, saved.id);
        assert_eq!(albums.items[0].track_count, 2);
        store.remove_library_entity_save(&saved.id).unwrap();
        assert!(
            !store
                .list_library_entities("album", None, "", 200, 0)
                .unwrap()
                .items[0]
                .explicitly_saved
        );
        assert_eq!(store.list_tracks("library", None).unwrap().len(), 2);
    }

    #[test]
    fn saved_album_preserves_repeated_track_occurrences_and_distinct_editions() {
        let (_dir, store) = db();
        let t = track("repeated");
        let mut album = entity(
            "album",
            "First edition",
            &t,
            Some("spotify"),
            Some("edition-one"),
        );
        album.total_tracks = Some(2);
        let first = store
            .save_library_album(album, vec![t.clone(), t.clone()], 2)
            .unwrap();
        let second = entity(
            "album",
            "Other edition",
            &t,
            Some("spotify"),
            Some("edition-two"),
        );
        let second = store.save_library_album(second, vec![t], 1).unwrap();
        let page = store
            .list_library_entity_tracks(
                &first.id,
                "",
                "sourceOrder",
                false,
                "all",
                None,
                None,
                200,
                0,
            )
            .unwrap();
        assert_eq!(page.total, 2);
        assert_eq!(page.tracks[0].id, page.tracks[1].id);
        assert_eq!(
            store
                .list_library_entities("album", None, "", 200, 0)
                .unwrap()
                .total,
            2
        );
        store.remove_library_entity_save(&first.id).unwrap();
        assert_eq!(
            store
                .list_library_entity_tracks(
                    &first.id,
                    "",
                    "sourceOrder",
                    false,
                    "all",
                    None,
                    None,
                    200,
                    0
                )
                .unwrap()
                .total,
            2
        );
        assert_eq!(
            store
                .list_library_entity_tracks(
                    &second.id,
                    "",
                    "sourceOrder",
                    false,
                    "all",
                    None,
                    None,
                    200,
                    0
                )
                .unwrap()
                .total,
            1
        );
    }

    #[test]
    fn release_window_uses_the_saved_track_date_before_entity_paging() {
        let (_dir, store) = db();
        let mut row = track("repeat");
        row.release_date = Some("1985".into());
        let album = entity(
            "album",
            "First edition",
            &row,
            Some("spotify"),
            Some("first"),
        );
        let saved = store
            .save_library_album(album, vec![row.clone(), row], 2)
            .unwrap();
        let page = |year: &str| {
            store
                .list_library_entity_tracks_with_scope(
                    &saved.id,
                    "",
                    "sourceOrder",
                    false,
                    "all",
                    None,
                    None,
                    1,
                    1,
                    true,
                    ReleaseWindow::parse(Some(year), Some(year)).unwrap(),
                )
                .unwrap()
        };
        assert_eq!(page("1985-07").total, 2);
        assert_eq!(page("1985-07").tracks.len(), 1);
        assert_eq!(page("1986").total, 0);
    }

    #[test]
    fn year_filter_and_sort_read_written_provider_dates_saved_earlier() {
        let (_dir, store) = db();
        for (id, date) in [
            ("older", "27 May 2016 00:00:00 GMT"),
            ("newer", "21 Oct 2022 00:00:00 GMT"),
        ] {
            let mut row = track(id);
            row.album = Some(id.into());
            row.release_date = Some(date.into());
            store
                .save_library_album(
                    entity("album", id, &row, Some("bandcamp"), Some(id)),
                    vec![row.clone()],
                    1,
                )
                .unwrap();
        }
        let page = |year: Option<&str>| {
            store
                .list_library_entities_filtered(
                    "album",
                    None,
                    "",
                    None,
                    year,
                    "year",
                    false,
                    10,
                    0,
                    ArtistGrouping::default(),
                )
                .unwrap()
                .items
                .into_iter()
                .map(|entry| entry.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(page(None), ["older", "newer"]);
        assert_eq!(page(Some("2022")), ["newer"]);
    }

    #[test]
    fn saved_album_does_not_hide_an_unlinked_same_title_release_using_a_shared_track() {
        let (_dir, store) = db();
        let mut shared = track("shared-recording");
        shared.release_date = Some("1998-01-01".into());
        shared.provenance =
            json!({"catalog":{"release":{"provider":"musicbrainz","id":"other-edition"}}});
        let saved = store
            .save_library_album(
                entity(
                    "album",
                    "Same title",
                    &shared,
                    Some("spotify"),
                    Some("saved-edition"),
                ),
                vec![shared.clone()],
                1,
            )
            .unwrap();

        // The saved release and listing metadata can legitimately describe two
        // unlinked editions of the same recording. Keep the listing's catalog
        // release evidence while retaining the explicit save as its own entity.
        {
            let conn = store.lock_connection().unwrap();
            let raw: String = conn
                .query_row(
                    "SELECT metadata FROM catalog_listings WHERE id=?1",
                    [&shared.id],
                    |row| row.get(0),
                )
                .unwrap();
            let mut listing: Track = decode(raw).unwrap();
            listing
                .provenance
                .as_object_mut()
                .unwrap()
                .remove("libraryAlbum");
            conn.execute(
                "UPDATE catalog_listings SET metadata=?2 WHERE id=?1",
                params![shared.id, encode(&listing).unwrap()],
            )
            .unwrap();
        }

        let albums = store
            .list_library_entities("album", None, "", 200, 0)
            .unwrap();
        assert_eq!(albums.total, 2);
        assert!(albums.items.iter().any(|album| album.id == saved.id));
        assert!(albums
            .items
            .iter()
            .any(|album| album.id == "album:ref:musicbrainz:other-edition"));
        assert_eq!(
            store
                .list_library_entities("album", None, "1998", 200, 0)
                .unwrap()
                .total,
            2
        );
        assert_eq!(
            store
                .list_library_entities("album", None, "musicbrainz", 200, 0)
                .unwrap()
                .total,
            1
        );
        assert_eq!(
            store
                .list_library_entities_by_source(
                    "album",
                    None,
                    "",
                    Some("musicbrainz"),
                    Some("1998"),
                    "year",
                    false,
                    200,
                    0,
                    ArtistGrouping::Individual,
                    None,
                    None
                )
                .unwrap()
                .total,
            2
        );
        assert_eq!(
            store
                .list_library_entities_by_source(
                    "album",
                    None,
                    "",
                    None,
                    Some("1998"),
                    "year",
                    false,
                    200,
                    0,
                    ArtistGrouping::Individual,
                    Some("spotify"),
                    None
                )
                .unwrap()
                .total,
            1
        );
        assert_eq!(
            store
                .list_library_entities_filtered(
                    "album",
                    None,
                    "",
                    None,
                    Some("1998"),
                    "source",
                    true,
                    200,
                    0,
                    ArtistGrouping::Individual,
                )
                .unwrap()
                .items[0]
                .id,
            saved.id
        );
    }

    #[test]
    fn verified_artist_links_merge_saves_and_track_membership_but_names_do_not() {
        let (_dir, store) = db();
        let t = track("one");
        let spotify = store
            .save_library_artist(entity(
                "artist",
                "Shared name",
                &t,
                Some("spotify"),
                Some("one"),
            ))
            .unwrap();
        let native = store
            .save_library_artist(entity(
                "artist",
                "Native spelling",
                &t,
                Some("musicbrainz"),
                Some("native-one"),
            ))
            .unwrap();
        assert!(
            store
                .library_saved_entity_status(&spotify.id)
                .unwrap()
                .unwrap()
                .explicitly_saved
        );
        assert_eq!(
            store
                .lock_connection()
                .unwrap()
                .query_row(
                    "SELECT dirty FROM library_entity_state WHERE id=1",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            1
        );
        store
            .save_library_artist(entity(
                "artist",
                "Shared name",
                &t,
                Some("spotify"),
                Some("unrelated"),
            ))
            .unwrap();
        assert_eq!(
            store
                .list_library_entities("artist", None, "", 200, 0)
                .unwrap()
                .total,
            3
        );
        store
            .link_library_entities("artist", "spotify", "one", "musicbrainz", "native-one")
            .unwrap();
        let artists = store
            .list_library_entities("artist", None, "", 200, 0)
            .unwrap();
        assert_eq!(artists.total, 2);
        let merged = store.library_entity_status(&spotify.id).unwrap().unwrap();
        assert_eq!(merged.id, native.id);
        assert!(merged.explicitly_saved);
        assert!(merged.aliases.contains(&spotify.id));
        store.remove_library_entity_save(&spotify.id).unwrap();
        assert!(store.library_entity_status(&native.id).unwrap().is_none());
        assert_eq!(
            store
                .list_library_entities("artist", None, "", 200, 0)
                .unwrap()
                .total,
            1
        );
    }

    #[test]
    fn verified_album_links_merge_same_edition_without_doubling_tracks_or_merging_remasters() {
        let (_dir, store) = db();
        let mut t = track("spotify-song");
        t.provenance = json!({"artistCredits":[{"name":"Spotify guest","artist":{"provider":"spotify","id":"guest-sp"}}]});
        let spotify = store
            .save_library_album(
                entity("album", "Shared album", &t, Some("spotify"), Some("one")),
                vec![t.clone()],
                1,
            )
            .unwrap();
        let mut native_track = track("native-song");
        native_track.provenance = json!({"artistCredits":[{"name":"Catalog guest","artist":{"provider":"musicbrainz","id":"guest-mb"}}]});
        let native = store
            .save_library_album(
                entity(
                    "album",
                    "Shared album",
                    &t,
                    Some("musicbrainz"),
                    Some("edition-one"),
                ),
                vec![native_track],
                1,
            )
            .unwrap();
        store
            .save_library_album(
                entity(
                    "album",
                    "Shared album",
                    &t,
                    Some("spotify"),
                    Some("remaster"),
                ),
                vec![track("remastered-song")],
                1,
            )
            .unwrap();
        assert_eq!(
            store
                .list_library_entities("album", None, "", 200, 0)
                .unwrap()
                .total,
            3
        );
        store
            .link_library_entities("album", "spotify", "one", "musicbrainz", "edition-one")
            .unwrap();
        let albums = store
            .list_library_entities("album", None, "", 200, 0)
            .unwrap();
        assert_eq!(albums.total, 2);
        let artists = store
            .list_library_entities("artist", None, "", 200, 0)
            .unwrap();
        for name in ["Spotify guest", "Catalog guest"] {
            let artist = artists
                .items
                .iter()
                .find(|artist| artist.name == name)
                .unwrap();
            assert_eq!(artist.album_count, 1);
            assert_eq!(
                store
                    .list_library_entities("album", Some(&artist.id), "", 200, 0)
                    .unwrap()
                    .total,
                1
            );
        }
        let merged = store.library_entity_status(&spotify.id).unwrap().unwrap();
        assert_eq!(merged.id, native.id);
        assert_eq!(merged.track_count, 1);
        assert_eq!(
            store
                .list_library_entity_tracks(
                    &spotify.id,
                    "",
                    "sourceOrder",
                    false,
                    "all",
                    None,
                    None,
                    200,
                    0
                )
                .unwrap()
                .total,
            1
        );
        store.remove_library_entity_save(&native.id).unwrap();
        assert!(
            !store
                .library_entity_status(&spotify.id)
                .unwrap()
                .unwrap()
                .explicitly_saved
        );
        assert_eq!(store.list_tracks("library", None).unwrap().len(), 3);
    }

    #[test]
    fn featured_credits_and_paging_do_not_merge_distinct_provider_artists() {
        let (_dir, store) = db();
        let mut one = track("Zulu");
        one.provenance = json!({"artistCredits":[{"name":"Same name","providerId":"one"},{"name":"Guest","providerId":"guest"}]});
        one.provider = "spotify".into();
        one.id = "spotify:Zulu".into();
        let mut two = track("Alpha");
        two.provider = "spotify".into();
        two.id = "spotify:Alpha".into();
        two.provenance = json!({"artistCredits":[{"name":"Same name","providerId":"two"},{"name":"Guest","providerId":"guest"}]});
        store.save_library_tracks(&[one, two]).unwrap();
        let artists = store
            .list_library_entities("artist", None, "", 200, 0)
            .unwrap();
        assert_eq!(artists.total, 3);
        let guest = artists.items.iter().find(|e| e.name == "Guest").unwrap();
        assert_eq!(guest.track_count, 2);
        assert_eq!(
            store
                .list_library_entities("album", Some(&guest.id), "", 200, 0)
                .unwrap()
                .total,
            1
        );
        let tracks = store
            .list_library_entity_tracks(&guest.id, "", "title", false, "all", None, None, 1, 1)
            .unwrap();
        assert_eq!(tracks.total, 2);
        assert_eq!(tracks.tracks[0].title, "Zulu");
    }
}

/// Listening value per listing for a list sorted in Rust; `None` for other sorts.
fn listening_values(
    conn: &Connection,
    sort: &str,
    stats: &play_stats::PlayStatsSnapshot,
    listing_ids: &[String],
) -> Result<Option<HashMap<String, f64>>> {
    let Some(value) = play_stats::recording_sort_sql(sort, "l.recording_id") else {
        return Ok(None);
    };
    play_stats::materialize(conn, stats)?;
    let mut values = HashMap::new();
    let mut statement = conn
        .prepare(&format!(
            "SELECT {value} FROM catalog_listings l WHERE l.id=?1"
        ))
        .map_err(err)?;
    for id in listing_ids {
        let played: Option<f64> = statement
            .query_row([id], |row| row.get(0))
            .optional()
            .map_err(err)?
            .flatten();
        if let Some(played) = played {
            values.insert(id.clone(), played);
        }
    }
    Ok(Some(values))
}

#[cfg(test)]
mod country_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn library_artists_are_counted_and_filtered_by_stored_country_only() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&dir.path().join("library.sqlite")).unwrap();
        let id = "10000000-0000-4000-8000-000000000001";
        for artist in [
            json!({"kind":"artist","name":"Chilean","provider":"musicbrainz","providerId":id}),
            json!({"kind":"artist","name":"Unplaced","provider":"spotify","providerId":"FixtureArtist"}),
        ] {
            store
                .save_library_artist(serde_json::from_value(artist).unwrap())
                .unwrap();
        }
        store
            .set_provider_cache(
                "artists.profile.musicbrainz",
                id,
                &json!({"country":"CL"}),
                60,
            )
            .unwrap();
        let page = |countries: &[String]| {
            store
                .list_library_entities_by_source(
                    "artist",
                    None,
                    "",
                    None,
                    None,
                    "name",
                    false,
                    10,
                    0,
                    ArtistGrouping::Individual,
                    None,
                    Some(countries),
                )
                .unwrap()
        };
        let all = page(&[]);
        assert_eq!(all.total, 2);
        assert_eq!(all.countries.len(), 2);
        let chile = page(&["CL".into()]);
        assert_eq!((chile.total, chile.items[0].name.as_str()), (1, "Chilean"));
        // The counts stay those of the other filters, so another country can be added.
        assert_eq!(chile.countries, all.countries);
        assert_eq!(page(&[String::new()]).items[0].name, "Unplaced");
    }
}
