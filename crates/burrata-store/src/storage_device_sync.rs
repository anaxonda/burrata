//! Device sync engine (see docs/specs/device-sync.md).
//!
//! Per-record last-writer-wins with hybrid logical clocks and tombstones. Local
//! changes are found by diffing the live tables against the last synced state
//! (`sync_collect`). Replicated playlist renames also publish at write time.
//! Remote changes are merged into `sync_records` and then materialised into
//! the live tables.
//! Every accepted op is appended to an oplog that peers pull by cursor.
//!
//! The tables are additive schema created on open; `user_version` is unchanged.
use super::*;
#[path = "storage_sync_fast.rs"]
mod fast;
pub use fast::Changes;
pub(super) use fast::Deferred;
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct PlaylistEntryStamp {
    revision: i64,
    external_version: i64,
    schema: i64,
    restore_generation: u64,
}

#[derive(Default)]
pub(super) struct PlaylistEntrySnapshotState {
    clean: Option<PlaylistEntryStamp>,
    trigger_schema: Option<i64>,
    restore_generation: u64,
}

impl PlaylistEntrySnapshotState {
    pub(super) fn invalidate(&mut self) {
        self.clean = None;
        self.trigger_schema = None;
        self.restore_generation += 1;
    }
}

/// The play-history domain's own revision, the revision of its records here, and
/// this database's data and schema versions. Equal stamps mean nothing to compare.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct HistoryStamp {
    domain: (u64, i64),
    records: i64,
    external_version: i64,
    schema: i64,
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
struct TrimAfterCollect;

#[cfg(all(target_os = "linux", target_env = "gnu"))]
impl Drop for TrimAfterCollect {
    fn drop(&mut self) {
        // SAFETY: glibc malloc_trim is thread-safe and takes only a padding size.
        unsafe {
            libc::malloc_trim(0);
        }
    }
}

// Observe actual remote wins over our own writes, never retries, relays of
// unchanged records, or two unrelated edits to the same key. Bounded and
// intentionally volatile. Only kind names and aggregate counts reach logs.
#[derive(Default)]
pub(super) struct FlipWatch {
    recent: HashMap<u64, (u8, std::time::Instant)>,
    paused: HashMap<String, std::time::Instant>,
}

impl FlipWatch {
    fn observe(
        &mut self,
        flips: &[(String, String, u64)],
        now: std::time::Instant,
    ) -> BTreeMap<String, usize> {
        const WINDOW: std::time::Duration = std::time::Duration::from_secs(15 * 60);
        const BACKOFF: std::time::Duration = std::time::Duration::from_secs(5 * 60);
        let mut report = BTreeMap::new();
        let mut repeated = HashSet::new();
        self.paused.retain(|_, until| now < *until + WINDOW);
        for (peer, kind, id) in flips {
            if self.recent.len() >= 2048 && !self.recent.contains_key(id) {
                self.recent
                    .retain(|_, (_, last)| now.duration_since(*last) < WINDOW);
                if self.recent.len() >= 2048 {
                    self.recent.clear();
                }
            }
            let (count, last) = self.recent.entry(*id).or_insert((0, now));
            if now.duration_since(*last) > WINDOW {
                *count = 0;
            }
            *last = now;
            *count = count.saturating_add(1);
            if *count >= 4 {
                if !self.paused.contains_key(peer) {
                    *report.entry(kind.clone()).or_default() += 1;
                }
                repeated.insert(peer);
            }
        }
        for peer in repeated {
            self.paused.insert(peer.clone(), now + BACKOFF);
        }
        report
    }
}

const APPLY_CHUNK: usize = 50;

const KIND_PASTED_LYRICS: &str = "pasted_lyrics";
pub const KIND_SETTING: &str = "setting";
pub const KIND_BOOKMARK: &str = "bookmark";
pub const KIND_NOTE: &str = "note";
pub const KIND_PLAYLIST: &str = "playlist";
const KIND_PLAYLIST_SOURCE: &str = "playlist_source";
pub const KIND_ENTRY: &str = "playlist_entry";
const LIVE_PLAYLIST_ENTRY_RECORDS_SQL: &str =
    "SELECT key,payload FROM sync_records WHERE kind=?1 AND deleted=0 AND key>=?2 AND key<?3";
pub const KIND_PLAYLIST_SECTION_ASSIGNMENT: &str = "playlist_section_assignment";
pub const KIND_SAVED_ENTITY: &str = "saved_entity";
pub const KIND_RADIO: &str = "radio_station";
/// Playlist sections, the playlist-to-section assignments and playlist display names: one record.
pub const KIND_SIDEBAR: &str = "sidebar_layout";
const SIDEBAR_KEY: &str = "layout";
const SIDEBAR_PREFERENCE: &str = "sidebarLayout.v1";
pub const KIND_PLAYLIST_ORGANIZATION: &str = "playlist_organization";
const HIERARCHY_PREFERENCE: &str = "playlistHierarchy.v1";
const EXPLICIT_ROOT_ORDER: &str = "playlist-organization:ordered-root-ids";
const FAVORITES_PREFERENCE: &str = "playlistPreferences.v1";
const FAVORITES_KEY: &str = "favoritesPlaylistId";
/// Play history events (a domain registered by the engine layer).
pub const KIND_HISTORY: &str = "play_history";
/// A saved (library) track from a provider; local files are not synced.
pub const KIND_SAVED_TRACK: &str = "saved_track";
/// A confirmed source match for a saved track (the verified playback source cache). Advisory: a
/// receiving device re-checks the evidence before it plays from the source.
pub const KIND_PLAYBACK_SOURCE: &str = "playback_source";
/// Grant of a link to a hub for a new member (sealed to that member).
pub const KIND_GRANT: &str = "link_grant";
/// A device's public record: name, sync public key, hub flag, whether it wants connections.
pub const KIND_DEVICE: &str = "device";
/// A connection secret sealed to one recipient device (ciphertext only).
pub const KIND_SEALED: &str = "sealed_secret";
/// A signed certificate that a device was removed from the group. Only a
/// removal certificate (checked by the service) makes a removal count; the
/// store never trusts a tombstone of a device record.
pub const KIND_REMOVAL: &str = "device_removal";
pub const LIBRARY_ENABLED: &str = "@library-enabled";
const LIKED_STREAM: &str = "liked_songs";

/// Give every kind its own stream. The live Liked Songs choice can also
/// travel on library-only links, independently of other settings.
fn stream<'a>(kind: &'a str, key: &str, deleted: bool) -> &'a str {
    if kind == KIND_SETTING && key == FAVORITES_KEY && !deleted {
        LIKED_STREAM
    } else {
        kind
    }
}

fn stream_allowed(name: &str, categories: &[String]) -> bool {
    if name == LIKED_STREAM {
        kind_allowed(KIND_SETTING, categories) || categories.iter().any(|c| c == CATEGORY_LIBRARY)
    } else {
        kind_allowed(name, categories)
    }
}

fn cursor(sender: &str, stream: &str, origin: &str) -> String {
    format!("@2:{sender}:{stream}:{origin}")
}

/// Most live device and removal records one store keeps (a relay cannot flood it).
pub const MAX_DEVICE_RECORDS: i64 = 64;
pub const CATEGORY_LIBRARY: &str = "library";
pub const CATEGORY_CONNECTIONS: &str = "connections";
pub const CATEGORY_HISTORY: &str = "history";
pub const CATEGORY_SETTINGS: &str = "settings";
/// Confirmed source matches, so a first play on another device skips matching.
pub const CATEGORY_SOURCES: &str = "sources";
/// Every category is on by default; each device may switch any of them off.
pub const ALL_CATEGORIES: [&str; 5] = [
    CATEGORY_LIBRARY,
    CATEGORY_HISTORY,
    CATEGORY_SETTINGS,
    CATEGORY_CONNECTIONS,
    CATEGORY_SOURCES,
];
/// Deleted records stay recoverable (and are not purged) for this long.
pub const TRASH_DAYS: i64 = 30;
pub const LIBRARY_KINDS: [&str; 12] = [
    KIND_PLAYLIST_SECTION_ASSIGNMENT,
    KIND_PLAYLIST_ORGANIZATION,
    KIND_SIDEBAR,
    KIND_SETTING,
    KIND_BOOKMARK,
    KIND_NOTE,
    KIND_PLAYLIST,
    KIND_PLAYLIST_SOURCE,
    KIND_ENTRY,
    KIND_SAVED_ENTITY,
    KIND_RADIO,
    KIND_SAVED_TRACK,
];
pub const MAX_KEY_BYTES: usize = 512;
pub const MAX_PAYLOAD_BYTES: usize = 256 * 1024;

fn payload_limit(kind: &str) -> usize {
    // Allowed controls, quotes and backslashes take at most two bytes in
    // JSON per input byte, plus the two enclosing quotes.
    if kind == KIND_PASTED_LYRICS {
        2 * Store::MAX_PASTED_LYRICS_BYTES + 2
    } else {
        MAX_PAYLOAD_BYTES
    }
}
/// Remote clocks further ahead of ours than this are refused.
pub const MAX_CLOCK_SKEW_MS: i64 = 5 * 60 * 1000;
/// Largest logical counter accepted from a peer (the clock string reserves six digits).
pub const MAX_HLC_COUNTER: u32 = 900_000;
/// One exchange batch stays under this many serialized payload bytes.
pub const MAX_BATCH_BYTES: usize = 512 * 1024;

/// Fields of the `application` settings object that sync. Everything else
/// (audio device, paths, window, tab bar, secrets) is device-specific.
pub const SYNCED_SETTING_KEYS: [&str; 29] = [
    // The group's one Liked Songs playlist (its id): see `apply_setting`.
    "favoritesPlaylistId",
    "theme",
    "crossfadeEnabled",
    "crossfadeSeconds",
    "softNextEnabled",
    "fadeOnPause",
    "fadePauseSeconds",
    "autoPreview",
    "playRadioOnClick",
    "showProviderCounts",
    "hideLibraryDuplicates",
    "searchSuggestionsEnabled",
    "showLibraryCatalogFilter",
    "markMissingDownloads",
    "markUnplayableRadioSongs",
    "liveBpmEnabled",
    "liveKeyEnabled",
    "analyzeStreamsAhead",
    "radioBeatDelaySeconds",
    "radioCheckSeconds",
    "recognitionPauseMinutes",
    "radioLyricsTiming",
    "embedLyricsOnDownload",
    "pauseOnSourceOpen",
    "sourceOpenAtPosition",
    // Saved Now Playing display presets (one JSON text; the active preset stays per device).
    "npDisplayPresets",
    "streamingQuality",
    "streamingQualityFallback",
    "hiResCap",
];

const SYSTEM_PLAYLIST_IDS: [&str; 1] = [DOWNLOADS_COLLECTION_ID];

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncOp {
    /// Immediate sender and its local delivery sequence. Replaced at every hop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<(String, i64)>,
    pub kind: String,
    pub key: String,
    pub hlc: String,
    pub origin: String,
    pub deleted: bool,
    #[serde(default)]
    pub payload: Value,
    /// Newest predecessor in the note or bookmark's per-author version vector.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// Maximum observed HLC for each remaining author, newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ancestors: Vec<String>,
    /// One independently acknowledged version, carried alongside the current
    /// record. Protocol 4 requires persisting this even on a stale carrier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_text: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApplyOutcome {
    pub applied: usize,
    pub playlist_organization_changed: bool,
    pub stale: usize,
    pub conflicts: usize,
    pub rejected: usize,
    /// Ops dropped because their clock is too far ahead of this device's.
    pub skewed: usize,
    /// What an open page may show was written into the live tables.
    pub shown: ShownChange,
}

/// Which open pages a sync may have changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShownChange {
    /// Playlists, Liked Songs, folders, saved songs, albums and artists, notes.
    pub library: bool,
    pub history: bool,
}

impl ShownChange {
    fn add(&mut self, kind: &str, key: &str) {
        match kind {
            KIND_HISTORY => self.history = true,
            KIND_SETTING => self.library |= key == FAVORITES_KEY,
            // Rebuilt entries and section assignments are kept as one marker per playlist.
            "entries" | "section-assignments" | "section-assignments-all" => self.library = true,
            _ => self.library |= LIBRARY_KINDS.contains(&kind),
        }
    }

    pub fn any(self) -> bool {
        self.library || self.history
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashItem {
    pub kind: String,
    pub key: String,
    pub label: String,
    pub deleted_at_ms: i64,
}

/// Which device owns a stopped link, independent of notice delivery.
#[derive(Clone, Copy)]
pub enum SyncPeerStop<'a> {
    Local { notice: Option<&'a str> },
    Remote,
    Removed,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPeer {
    pub peer_id: String,
    pub name: String,
    pub categories: Vec<String>,
    /// `active` or `stopped`.
    pub state: String,
    /// `initiator` (holds the connection) or `responder`.
    pub role: String,
    /// The peer's receipts for our streams at the last exchange.
    pub vv: BTreeMap<String, String>,
    pub last_sync_at: Option<String>,
    pub conflicts_resolved: i64,
    pub last_error: Option<String>,
}

pub(super) fn initialize(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS sync_source(peer TEXT); CREATE TABLE IF NOT EXISTS sync_meta(key TEXT PRIMARY KEY,value TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS sync_records(
            kind TEXT NOT NULL,key TEXT NOT NULL,hlc TEXT NOT NULL,origin TEXT NOT NULL,
            deleted INTEGER NOT NULL DEFAULT 0,fp TEXT NOT NULL DEFAULT '',payload TEXT NOT NULL DEFAULT 'null',
            PRIMARY KEY(kind,key));
         CREATE TABLE IF NOT EXISTS sync_projection(
            kind TEXT NOT NULL,key TEXT NOT NULL,fp TEXT NOT NULL,PRIMARY KEY(kind,key)) WITHOUT ROWID;
         CREATE TRIGGER IF NOT EXISTS sync_projection_replace AFTER UPDATE OF hlc ON sync_records BEGIN
            DELETE FROM sync_projection WHERE kind=OLD.kind AND key=OLD.key;
         END;
         CREATE TRIGGER IF NOT EXISTS sync_projection_remove AFTER DELETE ON sync_records BEGIN
            DELETE FROM sync_projection WHERE kind=OLD.kind AND key=OLD.key;
         END;
         CREATE TRIGGER IF NOT EXISTS sync_projection_membership AFTER UPDATE OF recording_id,in_library ON catalog_listings
         WHEN OLD.recording_id<>NEW.recording_id OR OLD.in_library<>NEW.in_library BEGIN
            DELETE FROM sync_projection WHERE kind='saved_track' AND key=OLD.id;
         END;
         -- A source match held back because its track was linked elsewhere or not
         -- saved gets another try. The marker keeps it from looking deleted.
         CREATE TRIGGER IF NOT EXISTS sync_projection_sources AFTER UPDATE OF recording_id,in_library ON catalog_listings
         WHEN OLD.recording_id<>NEW.recording_id OR OLD.in_library<>NEW.in_library BEGIN
            INSERT OR REPLACE INTO sync_meta(key,value)
            SELECT 'unmat:playback_source|'||key,'1' FROM sync_projection
            WHERE kind='playback_source' AND key>=OLD.id||'|' AND key<OLD.id||'}';
            DELETE FROM sync_projection
            WHERE kind='playback_source' AND key>=OLD.id||'|' AND key<OLD.id||'}';
         END;
         CREATE TRIGGER IF NOT EXISTS sync_projection_listing AFTER DELETE ON catalog_listings BEGIN
            DELETE FROM sync_projection WHERE kind='saved_track' AND key=OLD.id;
         END;
         CREATE INDEX IF NOT EXISTS sync_records_hlc ON sync_records(hlc);
         CREATE INDEX IF NOT EXISTS sync_records_collect ON sync_records(kind,key)
            WHERE fp<>'compacted';
         CREATE TABLE IF NOT EXISTS sync_outbox(
            seq INTEGER PRIMARY KEY AUTOINCREMENT,kind TEXT NOT NULL,key TEXT NOT NULL,
            origin TEXT NOT NULL,stream TEXT NOT NULL, UNIQUE(kind,key));
         CREATE INDEX IF NOT EXISTS sync_outbox_stream ON sync_outbox(stream,origin,seq);
         CREATE TABLE IF NOT EXISTS sync_streams(
            stream TEXT NOT NULL,origin TEXT NOT NULL,latest INTEGER NOT NULL,PRIMARY KEY(stream,origin));
         CREATE TABLE IF NOT EXISTS sync_rejections(
            sender TEXT NOT NULL,stream TEXT NOT NULL,origin TEXT NOT NULL,seq INTEGER NOT NULL,
            PRIMARY KEY(sender,stream,origin));
         CREATE TABLE IF NOT EXISTS sync_receipts(
            sender TEXT NOT NULL,stream TEXT NOT NULL,origin TEXT NOT NULL,seq INTEGER NOT NULL,
            PRIMARY KEY(sender,stream,origin));
         CREATE TRIGGER IF NOT EXISTS sync_outbox_latest AFTER INSERT ON sync_outbox BEGIN
            INSERT INTO sync_streams VALUES(NEW.stream,NEW.origin,NEW.seq)
            ON CONFLICT(stream,origin) DO UPDATE SET latest=excluded.latest;
         END;
         CREATE TRIGGER IF NOT EXISTS sync_outbox_remove AFTER DELETE ON sync_records BEGIN
            DELETE FROM sync_outbox WHERE kind=OLD.kind AND key=OLD.key;
         END;
         CREATE TABLE IF NOT EXISTS sync_peers(
            peer_id TEXT PRIMARY KEY,name TEXT NOT NULL,categories TEXT NOT NULL,state TEXT NOT NULL,
            role TEXT NOT NULL,vv TEXT NOT NULL DEFAULT '{}',
            last_sync_at TEXT,conflicts_resolved INTEGER NOT NULL DEFAULT 0,last_error TEXT);
         CREATE TABLE IF NOT EXISTS sync_entry_ids(
            playlist_id TEXT NOT NULL,occurrence_id TEXT NOT NULL,entry_id TEXT NOT NULL,
            PRIMARY KEY(playlist_id,occurrence_id));
         CREATE INDEX IF NOT EXISTS sync_entry_ids_shared
            ON sync_entry_ids(playlist_id,entry_id,occurrence_id);
         CREATE TABLE IF NOT EXISTS sync_moved_entries(
            playlist_id TEXT NOT NULL,occurrence_id TEXT NOT NULL,old_pos TEXT NOT NULL,
            PRIMARY KEY(playlist_id,occurrence_id));
         CREATE TABLE IF NOT EXISTS sync_text_versions(
            domain TEXT NOT NULL,local_key TEXT NOT NULL,content TEXT NOT NULL,
            PRIMARY KEY(domain,local_key,content)) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS sync_wire_versions(
            id INTEGER PRIMARY KEY,domain TEXT NOT NULL,wire_key TEXT NOT NULL,content TEXT NOT NULL,
            local_key TEXT, UNIQUE(domain,wire_key,content));
         CREATE INDEX IF NOT EXISTS sync_unresolved_versions ON sync_wire_versions(domain,wire_key)
            WHERE local_key IS NULL;
         CREATE TRIGGER IF NOT EXISTS sync_offer_version AFTER INSERT ON sync_wire_versions BEGIN
            INSERT INTO sync_outbox(kind,key,origin,stream)
            SELECT 'archive',NEW.id,origin,kind FROM sync_records
            WHERE kind=NEW.domain AND key=NEW.wire_key;
         END;
         -- Also covers legacy edit triggers already installed on upgraded profiles.
         -- Match snapshot_notes: unmapped occurrences use their own ID.
         CREATE TRIGGER IF NOT EXISTS sync_local_archive AFTER INSERT ON sync_text_versions BEGIN
            INSERT INTO sync_wire_versions(domain,wire_key,content,local_key)
            VALUES(NEW.domain,CASE WHEN NEW.domain='note' AND NEW.local_key GLOB 'playlist_entry|*'
                THEN COALESCE((SELECT 'playlist_entry|'||playlist_id||'/'||entry_id
                    FROM sync_entry_ids WHERE NEW.local_key='playlist_entry|'||playlist_id||'/'||occurrence_id),
                    NEW.local_key)
                ELSE NEW.local_key END,NEW.content,NEW.local_key)
            ON CONFLICT(domain,wire_key,content) DO NOTHING;
         END;
         CREATE TRIGGER IF NOT EXISTS archive_long_note BEFORE UPDATE OF body ON notes
         WHEN length(OLD.body)>8000 BEGIN
            INSERT OR IGNORE INTO sync_text_versions(domain,local_key,content)
            VALUES('note',OLD.target_kind||'|'||OLD.target_key,OLD.body);
         END;
         CREATE TRIGGER IF NOT EXISTS archive_long_bookmark BEFORE UPDATE OF note ON track_bookmarks
         WHEN length(OLD.note)>4000 BEGIN
            INSERT OR IGNORE INTO sync_text_versions(domain,local_key,content)
            VALUES('bookmark',OLD.id,OLD.note);
         END;
         CREATE TABLE IF NOT EXISTS sync_conflicts(
            id INTEGER PRIMARY KEY AUTOINCREMENT,at TEXT NOT NULL,kind TEXT NOT NULL,key TEXT NOT NULL,
            label TEXT NOT NULL,other_device TEXT NOT NULL,kept_both INTEGER NOT NULL DEFAULT 0);",
    )
    .map_err(err)?;
    // Match serde_json's quoted UTF-8 byte count, including escape sequences.
    // Index only exceptions so status reads don't have to serialize history.
    let oversized = format!("length(CAST(json_quote(content) AS BLOB)) > {MAX_PAYLOAD_BYTES}");
    // All archive offers (edit, replay, first carrier and author changes) go
    // through the outbox. Retire old offers too, without changing either copy
    // of the text or manufacturing a receipt for the skipped sequence.
    conn.execute_batch(&format!(
        "CREATE INDEX IF NOT EXISTS sync_large_versions ON sync_wire_versions(id)
            WHERE {oversized};
         CREATE VIEW IF NOT EXISTS sync_local_only_versions AS
            SELECT id FROM sync_wire_versions WHERE {oversized};
         CREATE TRIGGER IF NOT EXISTS sync_limit_archive BEFORE INSERT ON sync_outbox
         WHEN NEW.kind='archive' AND EXISTS(
            SELECT 1 FROM sync_local_only_versions WHERE id=NEW.key)
         BEGIN
            SELECT RAISE(IGNORE);
         END;
         DELETE FROM sync_outbox WHERE kind='archive' AND key IN
            (SELECT CAST(id AS TEXT) FROM sync_local_only_versions);"
    ))
    .map_err(err)?;
    // v1 maxima cannot prove receipt of any stream, even for unchanged links.
    // Seed only the local sending order. Never infer a remote acknowledgement.
    if meta_get(conn, "delivery-v2")?.is_none() {
        let tx = conn.unchecked_transaction().map_err(err)?;
        tx.execute_batch(
            "INSERT OR IGNORE INTO sync_outbox(kind,key,origin,stream)
             SELECT kind,key,origin,CASE WHEN kind='setting' AND key='favoritesPlaylistId'
                AND deleted=0 THEN 'liked_songs' ELSE kind END FROM sync_records ORDER BY hlc,kind,key;
             UPDATE sync_peers SET vv='{}';
             DELETE FROM sync_meta WHERE key GLOB 'category-replay:*' OR key GLOB 'category-offer:*'
                OR key GLOB 'library-needs-v1:*' OR key GLOB 'connections-needs-v1:*';"
        ).map_err(err)?;
        meta_set(&tx, "delivery-v2", "1")?;
        tx.commit().map_err(err)?;
    }
    // A pre-4 receipt proves only that the carrier arrived. Give existing
    // archives fresh sequences before backfilling edits missed by v1. New
    // rows get their own sequence from sync_offer_version or the first write.
    if meta_get(conn, "archive-replay-v4")?.is_none() {
        let tx = conn.unchecked_transaction().map_err(err)?;
        tx.execute_batch(
            "INSERT OR REPLACE INTO sync_outbox(kind,key,origin,stream)
             SELECT 'archive',v.id,r.origin,v.domain FROM sync_wire_versions v
             JOIN sync_records r ON r.kind=v.domain AND r.key=v.wire_key;
             INSERT OR IGNORE INTO sync_wire_versions(domain,wire_key,content,local_key)
             SELECT domain,local_key,content,local_key FROM sync_text_versions
             WHERE domain='bookmark' OR local_key NOT GLOB 'playlist_entry|*'
             UNION ALL
             SELECT domain,COALESCE('playlist_entry|'||playlist_id||'/'||entry_id,local_key),
                    content,local_key FROM sync_text_versions
             LEFT JOIN sync_entry_ids ON local_key='playlist_entry|'||playlist_id||'/'||occurrence_id
             WHERE domain='note' AND local_key GLOB 'playlist_entry|*'",
        )
        .map_err(err)?;
        meta_set(&tx, "archive-replay-v4", "1")?;
        tx.commit().map_err(err)?;
    }
    scrub_history_tombstones(conn)
}

// Older replicas kept playback details until every peer acknowledged the
// deletion. Drain a batch on open and during maintenance, even without peers.
// Keep clocks, fingerprints, outbox sequence numbers and the mark of the owner's
// own deletion intact: a peer that is offline or linked later removes nothing without it.
fn scrub_history_tombstones(conn: &Connection) -> Result<()> {
    // Bound reads too, using the (kind,key) primary key. Wrap to catch
    // profiles reopened by an older version between maintenance passes.
    const CURSOR: &str = "history-scrub-after";
    // One full pass a day: this runs after every exchange, and starting over each
    // time read and wrote the database every 30 seconds for as long as it was open.
    const DONE: &str = "history-scrub-day";
    let today = (chrono::Utc::now().timestamp() / 86_400).to_string();
    let after = meta_get(conn, CURSOR)?.unwrap_or_default();
    if after.is_empty() && meta_get(conn, DONE)?.as_deref() == Some(today.as_str()) {
        return Ok(());
    }
    let end: Option<String> = conn
        .query_row(
            "SELECT max(key) FROM (SELECT key FROM sync_records
         WHERE kind=?1 AND key>?2 ORDER BY key LIMIT 2000)",
            params![KIND_HISTORY, after],
            |r| r.get(0),
        )
        .map_err(err)?;
    if let Some(end) = end {
        conn.execute(
            "UPDATE sync_records SET payload='null'
             WHERE kind=?1 AND key>?2 AND key<=?3 AND deleted=1 AND payload NOT IN ('null',?4)",
            params![KIND_HISTORY, after, end, explicit_deletion().to_string()],
        )
        .map_err(err)?;
        meta_set(conn, CURSOR, &end)?;
    } else if !after.is_empty() {
        // Only a pass that saw records counts: an empty history has nothing to write.
        meta_set(conn, CURSOR, "")?;
        meta_set(conn, DONE, &today)?;
    }
    Ok(())
}

// ---------------------------------------------------------------- clocks

/// `"{wall_ms:013}-{counter:06}-{origin}"`: string order is the total order.
pub fn format_hlc(wall: i64, counter: u32, origin: &str) -> String {
    format!("{wall:013}-{counter:06}-{origin}")
}

pub fn parse_hlc(hlc: &str) -> Option<(i64, u32, &str)> {
    let wall = hlc.get(..13)?.parse().ok()?;
    if hlc.as_bytes().get(13) != Some(&b'-') {
        return None;
    }
    let counter = hlc.get(14..20)?.parse().ok()?;
    if hlc.as_bytes().get(20) != Some(&b'-') {
        return None;
    }
    Some((wall, counter, hlc.get(21..)?))
}

// -------------------------------------------------- fractional position keys

const DIGITS: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

fn digit_value(byte: u8) -> usize {
    DIGITS.iter().position(|d| *d == byte).unwrap_or(0)
}

/// Longest key this build makes. Longer ones an older build stored stay valid.
const MAX_POSITION_LEN: usize = 4096;

/// `key` as a base-62 fraction cut to `width` digits.
fn leading_digits(key: &[u8], width: usize) -> u128 {
    (0..width).fold(0, |value, at| {
        value * 62 + key.get(at).map_or(0, |d| digit_value(*d)) as u128
    })
}

/// `count` increasing keys strictly between `a` and `b` (`None` = open end), short
/// and made in one pass. `None` when there is no room between those two keys.
fn keys_between(a: Option<&str>, b: Option<&str>, count: usize) -> Option<Vec<String>> {
    // At an open end the next song usually lands there too: count on in steps of
    // one, four digits at a time, instead of halving what is left every time.
    let (append, prepend) = (a.is_some() && b.is_none(), a.is_none() && b.is_some());
    let need = count as u128;
    let mut low = a.unwrap_or_default().as_bytes();
    let mut high = b.map(str::as_bytes);
    let mut prefix: Vec<u8> = Vec::new();
    let (width, first, room) = loop {
        let digit = low.first().copied().unwrap_or(DIGITS[0]);
        if let Some(bound) = high {
            let top = *bound.first()?;
            if digit == top {
                prefix.push(top);
                low = low.get(1..).unwrap_or_default();
                high = Some(&bound[1..]);
                continue;
            }
        }
        if high.is_some() || digit != DIGITS[61] {
            // 62^20 fits in 128 bits.
            let step = if append || prepend { 4 } else { 1 };
            let found = (step..=20).step_by(step).find_map(|width| {
                let floor = leading_digits(low, width);
                let end = match high {
                    None => 62u128.pow(width as u32),
                    Some(bound) => {
                        let rest = bound.get(width..).unwrap_or_default();
                        leading_digits(bound, width)
                            + u128::from(rest.iter().any(|d| *d != DIGITS[0]))
                    }
                };
                let room = end.saturating_sub(floor + 1);
                (room >= need).then_some((width, floor, room))
            });
            if let Some(found) = found {
                break found;
            }
        }
        // Everything that starts with this digit and is above `low` still fits.
        prefix.push(digit);
        low = low.get(1..).unwrap_or_default();
        high = None;
    };
    if prefix.len() + width > MAX_POSITION_LEN {
        return None;
    }
    let keys: Vec<String> = (1..=need)
        .map(|nth| {
            let mut value = first
                + if append {
                    nth
                } else if prepend {
                    room - need + nth
                } else {
                    // Divide first: `room` can use nearly all 128 bits.
                    let gaps = need + 1;
                    (room + 1) / gaps * nth + (room + 1) % gaps * nth / gaps
                };
            let mut digits = vec![DIGITS[0]; width];
            for digit in digits.iter_mut().rev() {
                *digit = DIGITS[(value % 62) as usize];
                value /= 62;
            }
            while digits.last() == Some(&DIGITS[0]) {
                digits.pop();
            }
            let mut key = prefix.clone();
            key.extend(digits);
            String::from_utf8(key).ok()
        })
        .collect::<Option<_>>()?;
    // A peer can send a key with other characters or a trailing zero.
    let fits = keys
        .first()
        .is_none_or(|key| a.is_none_or(|a| a < key.as_str()))
        && keys
            .last()
            .is_none_or(|key| b.is_none_or(|b| key.as_str() < b));
    fits.then_some(keys)
}

/// A key strictly between `a` and `b` (`None` = unbounded). Requires `a < b`.
pub fn position_between(a: Option<&str>, b: Option<&str>) -> String {
    keys_between(a, b, 1)
        .and_then(|mut keys| keys.pop())
        .unwrap_or_else(|| format!("{}V", a.unwrap_or_default()))
}

/// Position keys for an ordered list of entries. The largest set of entries whose
/// stored keys are already in order keeps them; the rest get fresh keys between
/// their neighbours.
pub fn assign_positions(stored: &[Option<String>]) -> Vec<String> {
    let entries: Vec<_> = stored.iter().map(|key| (key.as_deref(), "")).collect();
    assign_entry_positions(&entries)
}

/// [`assign_positions`] for `(stored key, entry id)`: equal keys are in order when
/// their entry ids are, as in every rebuild.
fn assign_entry_positions(entries: &[(Option<&str>, &str)]) -> Vec<String> {
    // Longest increasing run, searched from the end: `tails[n]` starts the best
    // run of n + 1 entries, `after` links each entry to the next one it keeps.
    let mut tails: Vec<usize> = Vec::new();
    let mut after: Vec<Option<usize>> = vec![None; entries.len()];
    for (index, entry) in entries.iter().enumerate().rev() {
        if entry.0.is_none_or(str::is_empty) {
            continue;
        }
        let at = tails.partition_point(|tail| entries[*tail] > *entry);
        after[index] = at.checked_sub(1).map(|n| tails[n]);
        if at == tails.len() {
            tails.push(index);
        } else {
            tails[at] = index;
        }
    }
    let mut out = vec![String::new(); entries.len()];
    let mut kept = Vec::new();
    let mut next = tails.last().copied();
    while let Some(index) = next {
        out[index] = entries[index].0.unwrap_or_default().to_owned();
        kept.push(index);
        next = after[index];
    }
    let mut left: Vec<usize> = Vec::new();
    let mut right = kept.into_iter().peekable();
    loop {
        // Fill the gap before the next kept entry. Without room there (equal, foreign
        // or overlong keys), give up the neighbour with the longer key and retry.
        loop {
            let start = left.last().map_or(0, |index| index + 1);
            let end = right.peek().copied().unwrap_or(entries.len());
            if start == end {
                break;
            }
            let below = left.last().map(|index| out[*index].as_str());
            let above = right.peek().map(|index| out[*index].as_str());
            if let Some(keys) = keys_between(below, above, end - start) {
                for (slot, key) in out[start..end].iter_mut().zip(keys) {
                    *slot = key;
                }
                break;
            }
            if above.is_none_or(|above| below.is_some_and(|below| below.len() > above.len())) {
                left.pop();
            } else {
                right.next();
            }
        }
        match right.next() {
            Some(index) => left.push(index),
            None => return out,
        }
    }
}

// ------------------------------------------------------------- canonical json

fn canonical(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<_, _> =
                map.iter().map(|(k, v)| (k.clone(), canonical(v))).collect();
            Value::Object(sorted.into_iter().collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        other => other.clone(),
    }
}

/// What decides whether a record changed. Entries compare identity and
/// position only, so a peer normalising the track snapshot cannot echo.
fn fingerprint(kind: &str, payload: &Value) -> String {
    let basis = match kind {
        KIND_ENTRY => {
            let mut basis = json!({"track": payload["trackId"], "pos": payload["pos"]});
            if let Some(keys) = payload.get("radioObservations") {
                basis["radioObservations"] = keys.clone();
            }
            if let Some(guest) = payload.get("guest") {
                basis["guest"] = guest.clone();
            }
            basis
        }
        // The hydrated entity is a device cache (apply deliberately keeps an
        // existing copy). Only the save itself is shared state.
        KIND_SAVED_ENTITY => {
            json!({"kind":payload["kind"],"save":payload["save"],"explicit":payload["explicit"]})
        }
        KIND_SAVED_TRACK => json!({"track": payload["trackId"]}),
        KIND_BOOKMARK | KIND_NOTE => {
            let mut p = payload.clone();
            if let Some(map) = p.as_object_mut() {
                map.remove("conflictTexts");
                map.remove("updatedAt");
                map.remove("createdAt");
            }
            p
        }
        _ => payload.clone(),
    };
    canonical(&basis).to_string()
}

/// A match proof as the source cache keeps it: only its known fields, small and plain.
fn sanitized_source_proof(value: Value) -> Option<Value> {
    let object = value.as_object()?;
    const KEYS: [&str; 6] = [
        "version",
        "kind",
        "videoId",
        "channelId",
        "title",
        "durationSeconds",
    ];
    if object.is_empty()
        || object.len() > KEYS.len()
        || object.keys().any(|key| !KEYS.contains(&key.as_str()))
        || object
            .values()
            .any(|v| v.as_str().is_some_and(|text| text.chars().count() > 512))
    {
        return None;
    }
    Some(value)
}

pub fn valid_kind_name(kind: &str) -> bool {
    valid_kind(kind)
}

fn valid_kind(kind: &str) -> bool {
    if kind == KIND_HISTORY {
        return true;
    }
    LIBRARY_KINDS.contains(&kind)
        || kind == KIND_PASTED_LYRICS
        || kind == KIND_PLAYBACK_SOURCE
        || kind == KIND_DEVICE
        || kind == KIND_SEALED
        || kind == KIND_GRANT
        || kind == KIND_REMOVAL
}

/// Checks a live record's own signature before it is stored (device records).
/// It must not touch the store.
pub type RecordVerifier = Arc<dyn Fn(&str, &str, &Value) -> bool + Send + Sync>;

/// A record kind owned by a crate above the store (play history).
/// Marks a play-history tombstone as the owner's own deletion. A tombstone without it (an
/// older build's, which may only have lost its history) never removes a play.
pub fn explicit_deletion() -> Value {
    json!({"deleted":"explicit"})
}

pub trait SyncDomain: Send + Sync {
    fn watch_writes(&self, _wake: Arc<dyn Fn(bool) + Send + Sync>) -> Result<()> {
        Ok(())
    }
    fn kind(&self) -> &'static str;
    fn category(&self) -> &'static str;
    /// Everything that currently exists, by record key.
    fn snapshot(&self) -> std::result::Result<Vec<(String, Value)>, String>;
    /// A value that changes with every change `snapshot` could show, when that is
    /// cheap to know. Without one the domain is read in full on every collection.
    fn revision(&self) -> Option<(u64, i64)> {
        None
    }
    /// Whether the owner deleted this record. `None`: the domain keeps no such evidence, so
    /// absence from `snapshot` is a deletion. `Some(false)` keeps the record and restores it.
    fn deletion_recorded(&self, _key: &str) -> std::result::Result<Option<bool>, String> {
        Ok(None)
    }
    /// Bring back records that went missing without being deleted. Returns how many cannot
    /// be read; an error is worth retrying and must leave the domain to be compared again.
    fn restore(&self, records: &[(String, Value)]) -> std::result::Result<usize, String> {
        let mut unreadable = 0;
        for (key, payload) in records {
            unreadable += usize::from(self.apply(key, false, payload).is_err());
        }
        Ok(unreadable)
    }
    /// Write the winning state of one record.
    fn apply(&self, key: &str, deleted: bool, payload: &Value) -> std::result::Result<(), String>;
}

/// The category a link must include for this kind to travel. Device records
/// travel on any link (they carry public keys only).
pub fn kind_allowed(kind: &str, categories: &[String]) -> bool {
    let has = |c: &str| categories.iter().any(|x| x == c);
    match kind {
        KIND_DEVICE | KIND_GRANT | KIND_REMOVAL => !categories.is_empty(),
        KIND_HISTORY => has(CATEGORY_HISTORY),
        KIND_SEALED => has(CATEGORY_CONNECTIONS),
        KIND_PLAYBACK_SOURCE => has(CATEGORY_SOURCES),
        KIND_SETTING | KIND_PASTED_LYRICS => has(CATEGORY_SETTINGS),
        _ => has(CATEGORY_LIBRARY),
    }
}

// Track metadata is not part of what makes a saved track or a playlist entry
// differ (see `fingerprint`); it decides only whether the record fits the size
// limit. 16384 characters are at most 64 KiB, far below MAX_PAYLOAD_BYTES.
const LARGE_METADATA_CHANGED: &str = "(OLD.metadata IS NOT NEW.metadata
    AND MAX(length(OLD.metadata),length(NEW.metadata))>16384)";
const RECORDING_CHANGED: &str = "(OLD.id<>NEW.id OR OLD.favorite IS NOT NEW.favorite
    OR OLD.disposition IS NOT NEW.disposition OR OLD.manual_metadata IS NOT NEW.manual_metadata)";

fn playlist_source(value: &str) -> Option<&str> {
    matches!(
        value,
        "local"
            | "beatport"
            | "traxsource"
            | "spotify"
            | "youtube"
            | "shazam"
            | "lastfm"
            | "soundcloud"
            | "bandcamp"
    )
    .then_some(value)
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistCollectionView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_undo_guest_removal: Option<bool>,
    #[serde(flatten)]
    pub collection: Collection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_provider: Option<String>,
}

/// Project only the source group and collection ID from each device-local binding.
/// Remote account and write settings, source URLs and mirror paths stay in their tables.
fn local_playlist_sources(conn: &Connection) -> Result<BTreeMap<String, String>> {
    let mut stmt = conn
        .prepare(
            "SELECT json_extract(src.value,'$.collectionId'),'local'
           FROM settings s, json_each(s.value,'$.sources') src
          WHERE s.key='playlistSync.v1' AND src.type='object'
            AND json_type(src.value,'$.collectionId')='text'
         UNION ALL
         SELECT collection_id,provider FROM browser_sources
         UNION ALL
         SELECT json_extract(src.value,'$.collectionId'),json_extract(src.value,'$.provider')
           FROM settings s, json_each(s.value,'$.bindings') src
          WHERE s.key='remotePlaylists.v1' AND src.type='object'
            AND json_type(src.value,'$.collectionId')='text'
            AND json_type(src.value,'$.provider')='text'",
        )
        .map_err(err)?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(err)?;
    let mut sources = BTreeMap::new();
    for row in rows {
        let (id, provider) = row.map_err(err)?;
        if playlist_source(&provider).is_some() {
            sources.insert(id, provider);
        }
    }
    Ok(sources)
}

impl Store {
    pub fn valid_radio_observation(key: &str) -> bool {
        let Some((hash, detail)) = key
            .strip_prefix("radio_song:")
            .and_then(|v| v.split_once('#'))
        else {
            return false;
        };
        lower_hex_digest(hash)
            && (detail
                .strip_prefix("album:")
                .is_some_and(|album| !album.chars().any(char::is_control))
                || detail.strip_prefix("isrc:").is_some_and(|code| {
                    burrata_core::recording_identity::normalize_isrc(code).as_deref() == Some(code)
                }))
    }

    pub const MAX_PASTED_LYRICS_BYTES: usize = 200 * 1024;

    pub fn valid_pasted_lyrics(text: &str) -> bool {
        text.len() <= Self::MAX_PASTED_LYRICS_BYTES
            && !text.trim().is_empty()
            && !text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    }
}

fn lower_hex_digest(key: &str) -> bool {
    key.len() == 64
        && key
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Validation applied to every incoming op before it touches anything.
pub fn validate_op(op: &SyncOp) -> std::result::Result<(), String> {
    if op.ancestors.len() + usize::from(op.base.is_some()) > MAX_LINEAGE_ORIGINS
        || op
            .base
            .iter()
            .chain(&op.ancestors)
            .any(|h| predecessor_author(h).is_none() || h >= &op.hlc)
    {
        return Err("invalid predecessor clocks".into());
    }
    if !valid_kind(&op.kind) {
        return Err(format!("unknown record kind {}", op.kind));
    }
    if op.key.is_empty() || op.key.len() > MAX_KEY_BYTES {
        return Err("invalid record key".into());
    }
    match parse_hlc(&op.hlc) {
        Some((_, counter, _)) if counter <= MAX_HLC_COUNTER => {}
        _ => return Err("invalid clock".into()),
    }
    if op.kind == KIND_PASTED_LYRICS
        && (!lower_hex_digest(&op.key)
            || (!op.deleted && !op.payload.as_str().is_some_and(Store::valid_pasted_lyrics)))
    {
        return Err("Invalid pasted lyrics".into());
    }
    if op.kind == KIND_PLAYLIST_SECTION_ASSIGNMENT {
        let valid_key = op.key.split_once('/').is_some_and(|(playlist, entry)| {
            !playlist.is_empty() && !entry.is_empty() && !entry.contains('/')
        });
        let valid_assignment = op.payload.as_object().is_some_and(|fields| {
            fields.len() == 1
                && fields.get("sectionId").is_some_and(|value| {
                    value.is_null()
                        || value
                            .as_str()
                            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
                })
        });
        if op.deleted || !valid_key || !valid_assignment {
            return Err("invalid playlist section assignment".into());
        }
    }
    if let Some(text) = &op.archived_text {
        if !matches!(op.kind.as_str(), KIND_NOTE | KIND_BOOKMARK)
            || serde_json::to_string(text).map_err(err)?.len() > MAX_PAYLOAD_BYTES
        {
            return Err("invalid archived text".into());
        }
    }
    if op.payload.to_string().len() > payload_limit(&op.kind) {
        return Err("payload too large".into());
    }
    // A device is removed by a signed certificate, never by a bare tombstone.
    if op.deleted && op.kind == KIND_DEVICE {
        return Err("a device record is removed with a removal certificate".into());
    }
    // A live device record is authored by that device; a live sealed secret by its sender.
    if !op.deleted && op.kind == KIND_DEVICE && op.origin != op.key {
        return Err("a device record must come from that device".into());
    }
    if !op.deleted
        && op.kind == KIND_SEALED
        && op.payload["from"].as_str() != Some(op.origin.as_str())
    {
        return Err("a sealed secret must come from its sender".into());
    }
    if op.kind == KIND_PLAYLIST_SOURCE
        && !op.deleted
        && op.payload.as_str().and_then(playlist_source).is_none()
    {
        return Err("invalid playlist source group".into());
    }
    // Keep last: `is_newer_setting` relies on every other check having passed.
    if op.kind == KIND_SETTING && !SYNCED_SETTING_KEYS.contains(&op.key.as_str()) {
        return Err(SETTING_NOT_SYNCED.into());
    }
    Ok(())
}

const SETTING_NOT_SYNCED: &str = "setting is not synced";

/// A valid record for a setting this version has never heard of: a newer app
/// syncs it. A setting this version knows and keeps on the device (a path, the
/// audio device) is still refused, and so is a record with any other fault.
fn is_newer_setting(op: &SyncOp, now: i64) -> bool {
    op.kind == KIND_SETTING
        && validate_op(op).is_err_and(|error| error == SETTING_NOT_SYNCED)
        && parse_hlc(&op.hlc)
            .is_some_and(|(wall, _, origin)| wall - now <= MAX_CLOCK_SKEW_MS && origin == op.origin)
        && serde_json::to_value(Settings::default()).is_ok_and(|known| known.get(&op.key).is_none())
}

#[derive(Default)]
struct Snapshot {
    /// (kind,key) -> payload, for the kinds that were collected. What the fingerprint
    /// ignores (track metadata, entity caches) is left out; `sync_full_payload` adds it.
    records: BTreeMap<(String, String), Value>,
    kinds: BTreeSet<&'static str>,
    /// Factory values: an untouched setting is not a local edit and must not
    /// out-vote another device's real choice on the first exchange.
    setting_defaults: BTreeMap<String, Value>,
}

impl Snapshot {
    fn put(&mut self, kind: &'static str, key: String, payload: Value) {
        self.kinds.insert(kind);
        self.records.insert((kind.to_owned(), key), payload);
    }
}

impl Store {
    pub fn sync_device_id(&self) -> Result<String> {
        let conn = self.lock_connection()?;
        sync_device_id_in(&conn)
    }

    fn next_hlc(conn: &Connection, device: &str) -> Result<String> {
        let last = meta_get(conn, "hlc")?.unwrap_or_default();
        let (last_wall, last_counter) = parse_hlc(&format!("{last}-x"))
            .map(|(w, c, _)| (w, c))
            .unwrap_or((0, 0));
        let now = chrono::Utc::now().timestamp_millis();
        let (wall, counter) = if now > last_wall {
            (now, 0)
        } else if last_counter >= MAX_HLC_COUNTER {
            (last_wall + 1, 0)
        } else {
            (last_wall, last_counter + 1)
        };
        meta_set(conn, "hlc", &format!("{wall:013}-{counter:06}"))?;
        Ok(format_hlc(wall, counter, device))
    }

    fn observe_hlc(conn: &Connection, remote: &str) -> Result<()> {
        let Some((wall, counter, _)) = parse_hlc(remote) else {
            return Ok(());
        };
        if counter > MAX_HLC_COUNTER {
            return Ok(());
        }
        let last = meta_get(conn, "hlc")?.unwrap_or_default();
        let (lw, lc) = parse_hlc(&format!("{last}-x"))
            .map(|(w, c, _)| (w, c))
            .unwrap_or((0, 0));
        if (wall, counter) > (lw, lc) {
            meta_set(conn, "hlc", &format!("{wall:013}-{counter:06}"))?;
        }
        Ok(())
    }

    /// The saved-track projection depends only on listings and recording metadata.
    /// TEMP triggers observe writes on this connection (including raw SQL); SQLite's
    /// data_version observes other connections. Never compare pooled-reader versions.
    fn sync_saved_track_stamp(&self) -> Result<(i64, i64, i64)> {
        let conn = self.lock_connection()?;
        let schema: i64 = conn
            .query_row("PRAGMA main.schema_version", [], |r| r.get(0))
            .map_err(err)?;
        let previous = *self.sync_saved_tracks_clean.lock().map_err(err)?;
        if previous.is_none_or(|(_, _, old_schema)| old_schema != schema) {
            conn.execute_batch(
                "CREATE TEMP TABLE IF NOT EXISTS sync_saved_track_revision(value INTEGER NOT NULL);
                 INSERT INTO sync_saved_track_revision SELECT 0 WHERE NOT EXISTS(SELECT 1 FROM sync_saved_track_revision);",
            ).map_err(err)?;
            // Browsing, searching and sorting write these tables all the time. Only
            // a change the snapshot can see may cost a full comparison.
            let saved = |row: &str| {
                format!("({row}.in_library=1 AND {row}.id={row}.recording_id AND {row}.provider<>'local')")
            };
            // A listing outside the snapshot matters while a record still names it.
            let recorded = |row: &str| {
                format!("EXISTS(SELECT 1 FROM main.sync_records WHERE kind='saved_track' AND key={row}.id)")
            };
            let (old, new) = (saved("OLD"), saved("NEW"));
            let library_recording = |row: &str| {
                format!(
                    "EXISTS(SELECT 1 FROM main.catalog_listings l WHERE l.id={row}.id
                      AND l.recording_id=l.id AND l.in_library=1 AND l.provider<>'local')"
                )
            };
            for (table, event, columns, guard) in [
                ("catalog_listings", "INSERT", "", new.clone()),
                (
                    "catalog_listings",
                    "UPDATE",
                    " OF id,recording_id,provider,in_library,metadata",
                    format!(
                        "({old} OR {new} OR {}) AND (OLD.id<>NEW.id OR OLD.recording_id<>NEW.recording_id
                          OR OLD.provider<>NEW.provider OR OLD.in_library<>NEW.in_library
                          OR {LARGE_METADATA_CHANGED})",
                        recorded("OLD")
                    ),
                ),
                (
                    "catalog_listings",
                    "DELETE",
                    "",
                    format!("{old} OR {}", recorded("OLD")),
                ),
                ("recordings", "INSERT", "", library_recording("NEW")),
                (
                    "recordings",
                    "UPDATE",
                    " OF id,favorite,disposition,manual_metadata",
                    format!(
                        "{RECORDING_CHANGED} AND ({} OR {})",
                        library_recording("OLD"),
                        library_recording("NEW")
                    ),
                ),
                ("recordings", "DELETE", "", library_recording("OLD")),
                ("sync_records", "INSERT", "", "NEW.kind='saved_track'".into()),
                (
                    "sync_records",
                    "UPDATE",
                    "",
                    "OLD.kind='saved_track' OR NEW.kind='saved_track'".into(),
                ),
                ("sync_records", "DELETE", "", "OLD.kind='saved_track'".into()),
            ] {
                conn.execute_batch(&format!(
                    "CREATE TEMP TRIGGER IF NOT EXISTS sync_saved_track_{table}_{event}
                     AFTER {event}{columns} ON main.{table} WHEN {guard} BEGIN
                     UPDATE sync_saved_track_revision SET value=value+1; END;"
                ))
                .map_err(err)?;
            }
        }
        let revision = conn
            .query_row(
                "SELECT value FROM temp.sync_saved_track_revision",
                [],
                |r| r.get(0),
            )
            .map_err(err)?;
        let external = conn
            .query_row("PRAGMA main.data_version", [], |r| r.get(0))
            .map_err(err)?;
        Ok((revision, external, schema))
    }

    /// Scope the warm shortcut to the expensive ordered-entry projection.
    /// Check this on the writer: TEMP triggers see same-connection mutations;
    /// data_version is only comparable on that same connection.
    fn sync_playlist_entry_stamp(&self) -> Result<PlaylistEntryStamp> {
        let mut conn = self.lock_connection()?;
        let schema = conn
            .query_row("PRAGMA main.schema_version", [], |r| r.get(0))
            .map_err(err)?;
        let mut state = self.sync_playlist_entries_clean.lock().map_err(err)?;
        if state.trigger_schema != Some(schema) {
            state.invalidate();
            let install = conn.savepoint().map_err(err)?;
            install.execute_batch(
                "CREATE TEMP TABLE IF NOT EXISTS sync_playlist_entry_revision(value INTEGER NOT NULL);
                 INSERT INTO sync_playlist_entry_revision SELECT 0
                    WHERE NOT EXISTS(SELECT 1 FROM sync_playlist_entry_revision);",
            )
            .map_err(err)?;
            // Column-specific UPDATE triggers avoid invalidation from unrelated
            // collection names, sort projections, and other derived metadata.
            // Listings and recordings count only while a playlist holds them, and
            // the Downloads and system collections are not in the snapshot at all.
            let synced = format!(
                "({{row}}.collection_id<>'{DOWNLOADS_COLLECTION_ID}' AND {{row}}.collection_id NOT GLOB 'system:*')"
            );
            let listing_changed = format!(
                "(OLD.id<>NEW.id OR OLD.recording_id<>NEW.recording_id OR {LARGE_METADATA_CHANGED})"
            );
            for (table, update_columns, row_filter, changed) in [
                ("playlist_ordered_entries", "", synced.as_str(), ""),
                ("playlist_ordered_collections", "", synced.as_str(), ""),
                ("playlist_guest_entries", "", "", ""),
                ("radio_favorite_links", "", "", ""),
                ("collection_members", "", synced.as_str(), ""),
                (
                    "collections",
                    " OF id,deleted_at",
                    "",
                    "(OLD.id<>NEW.id OR OLD.deleted_at IS NOT NEW.deleted_at)",
                ),
                (
                    "catalog_listings",
                    " OF id,recording_id,metadata",
                    "EXISTS(SELECT 1 FROM main.playlist_ordered_entries WHERE listing_id={row}.id)",
                    listing_changed.as_str(),
                ),
                (
                    "recordings",
                    " OF id,favorite,disposition,manual_metadata",
                    "EXISTS(SELECT 1 FROM main.catalog_listings l JOIN main.playlist_ordered_entries e
                        ON e.listing_id=l.id WHERE l.recording_id={row}.id)",
                    RECORDING_CHANGED,
                ),
                ("sync_entry_ids", "", "", ""),
                ("sync_records", "", "{row}.kind='playlist_entry'", ""),
                (
                    "sync_meta",
                    "",
                    "({row}.key GLOB 'unmat:playlist_entry|*'
                      OR {row}.key GLOB 'unmat:entries|*'
                      OR {row}.key GLOB 'replaced|*')",
                    "",
                ),
            ] {
                for (event, update, rows) in [
                    ("INSERT", "", &["NEW"][..]),
                    ("UPDATE", update_columns, &["OLD", "NEW"][..]),
                    ("DELETE", "", &["OLD"][..]),
                ] {
                    let mut conditions = Vec::new();
                    if event == "UPDATE" && !changed.is_empty() {
                        conditions.push(changed.to_owned());
                    }
                    if !row_filter.is_empty() {
                        let predicates: Vec<_> = rows
                            .iter()
                            .map(|row| row_filter.replace("{row}", row))
                            .collect();
                        conditions.push(format!("({})", predicates.join(" OR ")));
                    }
                    let guard = if conditions.is_empty() {
                        String::new()
                    } else {
                        format!("WHEN {}", conditions.join(" AND "))
                    };
                    install
                        .execute_batch(&format!(
                            "DROP TRIGGER IF EXISTS temp.sync_playlist_entry_{table}_{event};
                         CREATE TEMP TRIGGER sync_playlist_entry_{table}_{event}
                         AFTER {event}{update} ON main.{table} {guard} BEGIN
                         UPDATE sync_playlist_entry_revision SET value=value+1; END;"
                        ))
                        .map_err(err)?;
                }
            }
            install.commit().map_err(err)?;
            state.trigger_schema = Some(schema);
        }
        Ok(PlaylistEntryStamp {
            revision: conn
                .query_row(
                    "SELECT value FROM temp.sync_playlist_entry_revision",
                    [],
                    |r| r.get(0),
                )
                .map_err(err)?,
            external_version: conn
                .query_row("PRAGMA main.data_version", [], |r| r.get(0))
                .map_err(err)?,
            schema,
            restore_generation: state.restore_generation,
        })
    }

    /// Reading and comparing every play is the largest part of a collection once
    /// nothing else has changed. `None` when the history cannot tell.
    fn sync_history_stamp(&self) -> Result<Option<HistoryStamp>> {
        let history = self
            .sync_domains
            .lock()
            .map_err(err)?
            .iter()
            .find(|domain| domain.kind() == KIND_HISTORY)
            .cloned();
        let Some(domain) = history.and_then(|history| history.revision()) else {
            return Ok(None);
        };
        let conn = self.lock_connection()?;
        let schema = conn
            .query_row("PRAGMA main.schema_version", [], |r| r.get(0))
            .map_err(err)?;
        let previous = *self.sync_history_clean.lock().map_err(err)?;
        if previous.is_none_or(|stamp| stamp.schema != schema) {
            conn.execute_batch(
                "CREATE TEMP TABLE IF NOT EXISTS sync_history_revision(value INTEGER NOT NULL);
                 INSERT INTO sync_history_revision SELECT 0 WHERE NOT EXISTS(SELECT 1 FROM sync_history_revision);",
            )
            .map_err(err)?;
            for (event, guard) in [
                ("INSERT", "NEW.kind='play_history'"),
                (
                    "UPDATE",
                    "OLD.kind='play_history' OR NEW.kind='play_history'",
                ),
                ("DELETE", "OLD.kind='play_history'"),
            ] {
                conn.execute_batch(&format!(
                    "CREATE TEMP TRIGGER IF NOT EXISTS sync_history_records_{event}
                     AFTER {event} ON main.sync_records WHEN {guard} BEGIN
                     UPDATE sync_history_revision SET value=value+1; END;"
                ))
                .map_err(err)?;
            }
        }
        Ok(Some(HistoryStamp {
            domain,
            records: conn
                .query_row("SELECT value FROM temp.sync_history_revision", [], |r| {
                    r.get(0)
                })
                .map_err(err)?,
            external_version: conn
                .query_row("PRAGMA main.data_version", [], |r| r.get(0))
                .map_err(err)?,
            schema,
        }))
    }

    /// Diff the live tables against the last synced state and log a local op
    /// for every create, change and removal. Returns the number of ops.
    pub fn sync_collect(&self) -> Result<usize> {
        self.sync_collect_with_changes(|_| {})
    }

    /// Report committed rebuilds even if collecting later local edits fails.
    pub fn sync_collect_with_changes(&self, note: impl FnOnce(ShownChange)) -> Result<usize> {
        let (_, _, change) = self.sync_retry_unmaterialized_with_changes()?;
        note(change);
        let changed = self.collect_after_retry()?;
        if let Some(message) = self.sync_meta("local-limit")? {
            return Err(message);
        }
        Ok(changed)
    }

    fn collect_after_retry(&self) -> Result<usize> {
        // The diff is computed from a WAL reader; the writer is then taken for
        // short transactions of COLLECT_CHUNK records each, so one big local
        // change never holds the writer (and every request behind it) for seconds.
        const COLLECT_CHUNK: usize = 100;
        // A local change may have released a track another device removed.
        self.retry_held_removals()?;
        let saved_track_stamp = self.sync_saved_track_stamp()?;
        let skip_saved_tracks =
            *self.sync_saved_tracks_clean.lock().map_err(err)? == Some(saved_track_stamp);
        let seeded_assignments = self.seed_playlist_section_assignments()?;
        let playlist_entry_stamp = self.sync_playlist_entry_stamp().ok();
        let skip_playlist_entries = playlist_entry_stamp.is_some_and(|stamp| {
            self.sync_playlist_entries_clean
                .lock()
                .is_ok_and(|state| state.clean == Some(stamp))
        });
        let history_stamp = self.sync_history_stamp()?;
        let skip_history = history_stamp.is_some()
            && *self.sync_history_clean.lock().map_err(err)? == history_stamp;
        #[cfg(test)]
        if !skip_saved_tracks || !skip_playlist_entries {
            FULL_PASSES.set(FULL_PASSES.get() + 1);
        }
        // Declared before the snapshot so even error paths drop all large
        // maps and SQLite guards before returning unused pages to glibc.
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        let _trim = (!skip_saved_tracks
            || !skip_playlist_entries
            || (history_stamp.is_some() && !skip_history))
            .then(|| TrimAfterCollect);
        // Read before the snapshot: only the moves it can see are used up.
        let moves: Vec<i64> = if skip_playlist_entries {
            Vec::new()
        } else {
            let conn = self.lock_read_connection()?;
            let mut statement = conn
                .prepare("SELECT rowid FROM sync_moved_entries")
                .map_err(err)?;
            let rows = statement
                .query_map([], |row| row.get(0))
                .map_err(err)?
                .collect::<rusqlite::Result<_>>()
                .map_err(err)?;
            rows
        };
        let snapshot = {
            #[cfg(all(target_os = "android", debug_assertions))]
            let _sync_io =
                crate::android_sync_io::sample_collect_detail(if skip_playlist_entries {
                    "collect_snapshot_entries_clean"
                } else {
                    "collect_snapshot_entries_dirty"
                });
            self.sync_snapshot(skip_saved_tracks, skip_playlist_entries, skip_history)?
        };
        #[cfg(test)]
        if let Some(interrupt) = AFTER_SNAPSHOT.take() {
            interrupt();
        }
        let mut projections = BTreeMap::new();
        let mut existing: BTreeMap<(String, String), (String, bool)> = BTreeMap::new();
        {
            #[cfg(all(target_os = "android", debug_assertions))]
            let _sync_io =
                crate::android_sync_io::sample_collect_detail("collect_existing_fingerprints");
            let conn = self.lock_read_connection()?;
            // Sparse exceptions only. Keep the real winner (including its HLC
            // and deletion bit) intact for forwarding, compaction and conflict checks.
            let kinds = serde_json::to_string(&snapshot.kinds).map_err(err)?;
            let mut exceptions = conn
                .prepare("SELECT kind,key,fp FROM sync_projection WHERE kind IN (SELECT value FROM json_each(?1))")
                .map_err(err)?;
            let rows = exceptions
                .query_map([&kinds], |r| {
                    Ok((
                        (r.get::<_, String>(0)?, r.get::<_, String>(1)?),
                        r.get::<_, String>(2)?,
                    ))
                })
                .map_err(err)?;
            for row in rows {
                let (k, fp) = row.map_err(err)?;
                projections.insert(k, fp);
            }
            let mut stmt = conn
                .prepare("SELECT kind,key,fp,deleted FROM sync_records INDEXED BY sync_records_collect WHERE fp<>'compacted' AND kind IN (SELECT value FROM json_each(?1))")
                .map_err(err)?;
            let rows = stmt
                .query_map([&kinds], |r| {
                    Ok((
                        (r.get::<_, String>(0)?, r.get::<_, String>(1)?),
                        (r.get::<_, String>(2)?, r.get::<_, i64>(3)? != 0),
                    ))
                })
                .map_err(err)?;
            for row in rows {
                let (k, mut v) = row.map_err(err)?;
                // Pre-upgrade fingerprints also included the local entity cache.
                if k.0 == KIND_SAVED_ENTITY && !v.1 && v.0.contains("\"entity\":") {
                    if let Ok(old) = serde_json::from_str::<Value>(&v.0) {
                        v.0 = fingerprint(KIND_SAVED_ENTITY, &old);
                    }
                }
                existing.insert(k, v);
            }
        }
        let mut upserts: Vec<(&(String, String), &Value, String)> = Vec::new();
        let previous_limits = self.sync_meta("local-limit-keys")?;
        let mut oversized: BTreeSet<(String, String)> = previous_limits
            .as_deref()
            .map(|s| serde_json::from_str(s).map_err(err))
            .transpose()?
            .unwrap_or_default();
        // A partial snapshot says nothing about skipped domains. In particular
        // their unpublished edits still need protection during incoming apply.
        oversized.retain(|(kind, _)| !snapshot.kinds.contains(kind.as_str()));
        for (k, payload) in &snapshot.records {
            let fp = fingerprint(&k.0, payload);
            if projections.get(k) == Some(&fp) {
                continue;
            }
            if k.0 == KIND_SETTING
                && !existing.contains_key(k)
                && snapshot.setting_defaults.get(&k.1) == Some(payload)
            {
                continue;
            }
            if k.0 == KIND_SETTING
                && k.1 == FAVORITES_KEY
                && self
                    .sync_meta("unmat:setting|favoritesPlaylistId")?
                    .is_some()
            {
                continue;
            }
            if k.0 == KIND_SETTING && k.1 == FAVORITES_KEY && existing.contains_key(k) {
                continue;
            }
            // A play never changes after it was recorded and the live history keeps
            // its first copy. Publishing a copy that differs from the shared record
            // would make the devices answer each other for ever.
            if k.0 == KIND_HISTORY && existing.contains_key(k) {
                continue;
            }
            if existing
                .get(k)
                .is_some_and(|(old, dead)| !dead && *old == fp)
            {
                continue;
            }
            let Some(full) = self.sync_full_payload(k, payload)? else {
                continue;
            };
            if k.1.is_empty()
                || k.1.len() > MAX_KEY_BYTES
                || full.to_string().len() > payload_limit(&k.0)
            {
                // Keep the live row in the snapshot so it cannot look deleted.
                oversized.insert(k.clone());
                continue;
            }
            upserts.push((k, payload, fp));
        }
        let removals: Vec<&(String, String)> = existing
            .iter()
            .filter(|(k, (_, dead))| {
                !*dead
                    && !(k.0 == KIND_SETTING && k.1 == FAVORITES_KEY)
                    && snapshot.kinds.contains(k.0.as_str())
                    && !projections.get(*k).is_some_and(String::is_empty)
                    && !snapshot.records.contains_key(*k)
            })
            .map(|(k, _)| k)
            .collect();
        // Missing is not deleted where a domain can tell the two apart: a lost or replaced
        // history gets its plays back from the replica instead of deleting them everywhere.
        let history = self
            .sync_domains
            .lock()
            .map_err(err)?
            .iter()
            .find(|domain| domain.kind() == KIND_HISTORY)
            .cloned();
        // The other way round: an older copy of the history can hold a play the owner has
        // deleted since. Its peers have the deletion already and will not send it again.
        if let Some(domain) = history
            .as_ref()
            .filter(|_| snapshot.kinds.contains(KIND_HISTORY))
        {
            let deleted: Vec<String> = {
                let conn = self.lock_read_connection()?;
                let mut statement = conn
                    .prepare(
                        "SELECT key FROM sync_records WHERE kind=?1 AND deleted=1 AND payload=?2",
                    )
                    .map_err(err)?;
                let keys = statement
                    .query_map(
                        params![KIND_HISTORY, explicit_deletion().to_string()],
                        |row| row.get(0),
                    )
                    .map_err(err)?
                    .collect::<rusqlite::Result<_>>()
                    .map_err(err)?;
                keys
            };
            for key in deleted {
                if snapshot
                    .records
                    .contains_key(&(KIND_HISTORY.to_owned(), key.clone()))
                {
                    domain.apply(&key, true, &explicit_deletion())?;
                }
            }
        }
        let mut explicit_history = false;
        // Lost plays go back a batch at a time, so only one batch of them is held.
        let mut lost: Vec<(String, Value)> = Vec::new();
        let mut recovery_failed = false;
        let mut unreadable = 0;
        let mut deletions = Vec::with_capacity(removals.len());
        for k in removals {
            if let Some(domain) = history.as_ref().filter(|_| k.0 == KIND_HISTORY) {
                match domain.deletion_recorded(&k.1)? {
                    Some(false) => {
                        // After a failure nothing more is loaded: the next pass starts over.
                        if !recovery_failed {
                            if let Some((_, payload)) = self.sync_record(KIND_HISTORY, &k.1)? {
                                lost.push((k.1.clone(), payload));
                                #[cfg(test)]
                                RECOVERY.with(|held| {
                                    let (loaded, peak) = held.get();
                                    held.set((loaded + 1, peak.max(lost.len())));
                                });
                            }
                            if lost.len() == COLLECT_CHUNK {
                                recovery_failed =
                                    !restore_lost(domain.as_ref(), &mut lost, &mut unreadable);
                            }
                        }
                        continue;
                    }
                    Some(true) => explicit_history = true,
                    None => {}
                }
            }
            deletions.push(k);
        }
        if let Some(domain) = history.as_ref().filter(|_| !lost.is_empty()) {
            recovery_failed = !restore_lost(domain.as_ref(), &mut lost, &mut unreadable);
        }
        // They stay in the replica and are tried again only when the history changes.
        if unreadable > 0 {
            eprintln!("{unreadable} plays in the sync replica cannot be read");
        }
        let limit_keys = (!oversized.is_empty())
            .then(|| serde_json::to_string(&oversized))
            .transpose()
            .map_err(err)?;
        if limit_keys != previous_limits
            || self.sync_meta("local-limit")?.is_some() != limit_keys.is_some()
        {
            let mut conn = self.lock_connection()?;
            let tx = conn.transaction().map_err(err)?;
            if let (Some(first), Some(keys)) = (oversized.first(), limit_keys) {
                meta_set(
                    &tx,
                    "local-limit",
                    &format!(
                        "Cannot sync {}. Reduce the record to 256 KiB and its key to 512 bytes.",
                        first.0
                    ),
                )?;
                meta_set(&tx, "local-limit-keys", &keys)?;
            } else {
                tx.execute(
                    "DELETE FROM sync_meta WHERE key IN ('local-limit','local-limit-keys')",
                    [],
                )
                .map_err(err)?;
            }
            tx.commit().map_err(err)?;
        }
        let mut changed = seeded_assignments;
        // Playlist entries this pass leaves unpublished keep their move evidence.
        let mut unpublished: Vec<&str> = oversized
            .iter()
            .filter(|(kind, _)| kind == KIND_ENTRY)
            .map(|(_, key)| key.as_str())
            .collect();
        for chunk in upserts.chunks(COLLECT_CHUNK) {
            // Read before taking the writer. One that outgrew the limit since the
            // check above is left for the next pass to report.
            let mut full = Vec::with_capacity(chunk.len());
            for (k, payload, fp) in chunk {
                let Some(payload) = self.sync_full_payload(k, payload)? else {
                    continue;
                };
                if payload.to_string().len() <= payload_limit(&k.0) {
                    full.push((*k, payload, fp));
                } else if k.0 == KIND_ENTRY {
                    unpublished.push(&k.1);
                }
            }
            let mut conn = self.lock_connection()?;
            let device = sync_device_id_in(&conn)?;
            let tx = conn.transaction().map_err(err)?;
            for &(k, ref payload, fp) in &full {
                if materialization_pending(&tx, &k.0, &k.1)? || !still_present(&tx, k, payload)? {
                    if k.0 == KIND_ENTRY {
                        unpublished.push(&k.1);
                    }
                    continue;
                }
                // Re-check under the writer: a sync apply may have landed in between.
                let current: Option<(String, bool, String)> = tx
                    .query_row(
                        "SELECT fp,deleted<>0,hlc FROM sync_records WHERE kind=?1 AND key=?2",
                        params![k.0, k.1],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .optional()
                    .map_err(err)?;
                if k.0 == KIND_HISTORY && current.is_some() {
                    continue;
                }
                if k.0 == KIND_SETTING && k.1 == FAVORITES_KEY && current.is_some() {
                    continue;
                }
                if current
                    .as_ref()
                    .is_some_and(|(old, dead, _)| !dead && old == fp)
                {
                    continue;
                }
                if matches!(k.0.as_str(), KIND_NOTE | KIND_BOOKMARK) {
                    if let Some((_, _, previous)) = &current {
                        extend_lineage(&tx, &k.0, &k.1, previous)?;
                    }
                }
                let hlc = Self::next_hlc(&tx, &device)?;
                write_record(&tx, &k.0, &k.1, &hlc, &device, false, fp, payload)?;
                changed += 1;
            }
            tx.commit().map_err(err)?;
            drop(conn);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        for chunk in deletions.chunks(COLLECT_CHUNK) {
            let mut conn = self.lock_connection()?;
            let device = sync_device_id_in(&conn)?;
            let tx = conn.transaction().map_err(err)?;
            for k in chunk {
                let previous: Option<String> = tx
                    .query_row(
                        "SELECT hlc FROM sync_records WHERE deleted=0 AND kind=?1 AND key=?2",
                        params![k.0, k.1],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(err)?;
                let Some(previous) = previous else {
                    continue;
                };
                // A record that could not be written into the live tables is not
                // a deletion: never turn it into a tombstone.
                if materialization_pending(&tx, &k.0, &k.1)? {
                    continue;
                }
                let hlc = Self::next_hlc(&tx, &device)?;
                let mut last: Value = tx
                    .query_row(
                        "SELECT payload FROM sync_records WHERE kind=?1 AND key=?2",
                        params![k.0, k.1],
                        |r| r.get::<_, String>(0),
                    )
                    .ok()
                    .and_then(|p| serde_json::from_str(&p).ok())
                    .unwrap_or(Value::Null);
                if k.0 == KIND_SAVED_TRACK {
                    if let Some(new_id) = meta_get(&tx, &format!("replaced|{}", k.1))? {
                        if last.is_object() {
                            last["replacedBy"] = Value::String(new_id);
                        }
                    }
                }
                if explicit_history && k.0 == KIND_HISTORY {
                    last = explicit_deletion();
                }
                extend_lineage(&tx, &k.0, &k.1, &previous)?;
                write_record(&tx, &k.0, &k.1, &hlc, &device, true, "", &last)?;
                changed += 1;
            }
            tx.commit().map_err(err)?;
            drop(conn);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        // An older build can already hold the group selection while still using
        // its independent local list. Capture any local edits before adopting.
        let _ = self.sync_reconcile_favorites();
        // Publish only a revision that remained stable throughout the comparison.
        // Our own writes deliberately require one final full comparison next time.
        if !skip_saved_tracks && self.sync_saved_track_stamp()? == saved_track_stamp {
            *self.sync_saved_tracks_clean.lock().map_err(err)? = Some(saved_track_stamp);
        }
        if history_stamp.is_some()
            && !skip_history
            && !recovery_failed
            && self.sync_history_stamp()? == history_stamp
        {
            *self.sync_history_clean.lock().map_err(err)? = history_stamp;
        }
        // The comparison has used these moves, also one that ended where it began. A move
        // made since has a row id of its own and stays.
        if !moves.is_empty() && snapshot.kinds.contains(KIND_ENTRY) {
            self.lock_connection()?
                .execute(
                    "DELETE FROM sync_moved_entries WHERE rowid IN (SELECT value FROM json_each(?1))
                     AND playlist_id||'/'||COALESCE((SELECT m.entry_id FROM sync_entry_ids m
                         WHERE m.playlist_id=sync_moved_entries.playlist_id
                         AND m.occurrence_id=sync_moved_entries.occurrence_id),occurrence_id)
                     NOT IN (SELECT value FROM json_each(?2))",
                    params![
                        serde_json::to_string(&moves).map_err(err)?,
                        serde_json::to_string(&unpublished).map_err(err)?
                    ],
                )
                .map_err(err)?;
        }
        if let Some(stamp) = playlist_entry_stamp.filter(|_| !skip_playlist_entries) {
            if self.sync_playlist_entry_stamp().ok() == Some(stamp) {
                if let Ok(mut state) = self.sync_playlist_entries_clean.lock() {
                    if state.restore_generation == stamp.restore_generation {
                        state.clean = Some(stamp);
                    }
                }
            }
        }
        Ok(changed)
    }

    /// Receipts from this immediate sender only. Do not disclose other links'
    /// progress, or let different paths to the same origin cover one another.
    pub fn sync_vv_for(&self, sender: &str) -> Result<BTreeMap<String, String>> {
        let conn = self.lock_read_connection()?;
        receipts(&conn, Some(sender))
    }

    /// Local diagnostics and in-process transfers. The wire uses sync_vv_for.
    pub fn sync_vv(&self) -> Result<BTreeMap<String, String>> {
        let sender = self.sync_device_id()?;
        let conn = self.lock_read_connection()?;
        let mut vv = receipts(&conn, None)?;
        for (name, origin, latest) in streams(&conn)? {
            vv.insert(cursor(&sender, &name, &origin), latest.to_string());
        }
        Ok(vv)
    }

    pub fn sync_ops_for(
        &self,
        peer_vv: &BTreeMap<String, String>,
        categories: &[String],
        limit: usize,
    ) -> Result<(Vec<SyncOp>, bool)> {
        self.sync_ops_for_peer("", peer_vv, categories, limit)
    }

    /// Rotate the first stream independently for each link, even when a
    /// single record fills the page and the peer makes no receipt progress.
    pub fn sync_ops_for_peer(
        &self,
        peer: &str,
        peer_vv: &BTreeMap<String, String>,
        categories: &[String],
        limit: usize,
    ) -> Result<(Vec<SyncOp>, bool)> {
        #[cfg(all(target_os = "android", debug_assertions))]
        let _sync_io = crate::android_sync_io::sample_collect_detail("initiator_select_ops");
        let sender = self.sync_device_id()?;
        // Keep the per-stream seeks and ancestry reads on one WAL snapshot.
        let reader = self.lock_read_connection()?;
        let conn = reader.unchecked_transaction().map_err(err)?;
        let mut ops = Vec::new();
        let mut bytes = 0;
        let rotation = format!("page-after:{peer}");
        let after: (String, String) = meta_get(&conn, &rotation)?
            .map(|s| serde_json::from_str(&s).map_err(err))
            .transpose()?
            .unwrap_or_default();
        let mut queue = std::collections::VecDeque::new();
        let mut available = streams(&conn)?;
        available.sort_unstable();
        let split =
            available.partition_point(|(name, origin, _)| (name, origin) <= (&after.0, &after.1));
        available.rotate_left(split);
        for (name, origin, latest) in available {
            let seen = acknowledged(peer_vv, &sender, &name, &origin, latest);
            if seen < latest && stream_allowed(&name, categories) {
                queue.push_back((name, origin, seen, latest));
            }
        }
        let mut leader = None;
        let mut more = false;
        let mut oversize = false;
        let mut next = conn.prepare_cached(PENDING_SQL).map_err(err)?;
        // Take one head at a time. Never skip over a refused head, even
        // when the other streams still have room on the page.
        while let Some((name, origin, seen, latest)) = queue.pop_front() {
            let mut rows = next.query(params![name, origin, seen]).map_err(err)?;
            let Some(row) = rows.next().map_err(err)? else {
                continue;
            };
            if ops.len() >= limit {
                more = true;
                break;
            }
            let seq: i64 = row.get(0).map_err(err)?;
            let kind: String = row.get(1).map_err(err)?;
            let key: String = row.get(2).map_err(err)?;
            let deleted: bool = row.get(4).map_err(err)?;
            let mut payload: String = row.get(5).map_err(err)?;
            if deleted
                && (kind == KIND_SEALED
                    || (kind == KIND_HISTORY && payload != explicit_deletion().to_string()))
            {
                payload = "null".into();
            }
            if payload.len() > payload_limit(&kind) || key.len() > MAX_KEY_BYTES || key.is_empty() {
                // A pre-upgrade replica may already contain an unsendable record.
                oversize = true;
                continue;
            }
            let mut clocks = lineage(&conn, &kind, &key)?.into_iter();
            let archived_text: Option<String> = row.get(6).map_err(err)?;
            let size = payload.len()
                + archived_text
                    .as_ref()
                    .map_or(0, |text| json!(text).to_string().len() + 16)
                + key.len()
                + 192
                + clocks.as_slice().iter().map(|h| h.len() + 3).sum::<usize>();
            if !ops.is_empty() && bytes + size > MAX_BATCH_BYTES {
                more = true;
                break;
            }
            bytes += size;
            leader.get_or_insert_with(|| (name.clone(), origin.clone()));
            let base = clocks.next();
            let ancestors: Vec<_> = clocks.collect();
            ops.push(SyncOp {
                delivery: Some((sender.clone(), seq)),
                kind,
                key,
                origin: origin.clone(),
                hlc: row.get(3).map_err(err)?,
                deleted,
                base,
                ancestors,
                archived_text,
                payload: serde_json::from_str(&payload).unwrap_or(Value::Null),
            });
            if seq < latest {
                queue.push_back((name, origin, seq, latest));
            }
        }
        drop(next);
        drop(conn);
        drop(reader);
        // Protocol 2 requires strictly increasing sender sequences on the wire.
        ops.sort_unstable_by_key(|op| op.delivery.as_ref().map(|(_, seq)| *seq));
        if more {
            if let Some(leader) = leader.filter(|l| l != &after) {
                self.sync_set_meta(&rotation, &serde_json::to_string(&leader).map_err(err)?)?;
            }
        }
        let warning = format!("unsendable:{peer}");
        if oversize {
            self.sync_set_meta(&warning, "1")?;
        } else if !more && self.sync_meta(&warning)?.is_some() {
            self.sync_delete_meta(&warning)?;
        }
        if !peer.is_empty() && !ops.is_empty() {
            let mut offered = BTreeMap::new();
            for op in &ops {
                let name = stream(&op.kind, &op.key, op.deleted);
                if let Some((_, seq)) = &op.delivery {
                    // Pages are sorted. The final sequence covers the entire
                    // offered prefix, including rejections after its head.
                    offered.insert(cursor(&sender, name, &op.origin), *seq);
                }
            }
            self.sync_set_meta(
                &format!("offered:{peer}"),
                &serde_json::to_string(&offered).map_err(err)?,
            )?;
        }
        Ok((ops, more))
    }

    /// Warnings survive probes and unrelated successful pages without making
    /// an otherwise active link appear offline.
    pub fn sync_delivery_warning(&self, peer: &str) -> Result<Option<String>> {
        let conn = self.lock_read_connection()?;
        if let Some(message) = meta_get(&conn, "local-limit")? {
            return Ok(Some(message));
        }
        if conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sync_local_only_versions)",
                [],
                |r| r.get::<_, bool>(0),
            )
            .map_err(err)?
        {
            return Ok(Some(
                "Some archived notes or bookmarks exceed the sync size limit and remain on this device.".into(),
            ));
        }
        if meta_get(&conn, &format!("unsendable:{peer}"))?.is_some() {
            return Ok(Some(
                "A queued record exceeds the sync limits. Reduce its size and retry.".into(),
            ));
        }
        let rejected: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sync_rejections WHERE sender=?1)",
                [peer],
                |r| r.get(0),
            )
            .map_err(err)?;
        if rejected {
            return Ok(Some("Some incoming changes were rejected and remain unacknowledged. Other changes can still sync.".into()));
        }
        if meta_get(&conn, &format!("unacked:{peer}"))?.is_some() {
            return Ok(Some(
                "The other device has not acknowledged some changes. They remain queued for retry."
                    .into(),
            ));
        }
        Ok(None)
    }

    pub fn sync_pending_for(&self, peer_id: &str) -> Result<i64> {
        let Some(peer) = self.sync_peer(peer_id)? else {
            return Ok(0);
        };
        let sender = self.sync_device_id()?;
        let conn = self.lock_read_connection()?;
        let mut pending = 0;
        let mut count = conn
            .prepare_cached(
                "SELECT count(*) FROM sync_outbox WHERE stream=?1 AND origin=?2 AND seq>?3",
            )
            .map_err(err)?;
        for (name, origin, latest) in streams(&conn)? {
            if stream_allowed(&name, &peer.categories) {
                let seen = acknowledged(&peer.vv, &sender, &name, &origin, latest);
                if seen < latest {
                    pending += count
                        .query_row(params![name, origin, seen], |r| r.get::<_, i64>(0))
                        .map_err(err)?;
                }
            }
        }
        Ok(pending)
    }

    /// Insert or change a record that is not mirrored from a live table
    /// (device records, sealed secrets). Returns true when a new op was made.
    pub fn sync_put_local(&self, kind: &str, key: &str, payload: &Value) -> Result<bool> {
        if kind != KIND_DEVICE && kind != KIND_SEALED && kind != KIND_REMOVAL {
            return Err(
                "only device, removal and sealed-secret records are written directly".into(),
            );
        }
        let mut conn = self.lock_connection()?;
        let device = sync_device_id_in(&conn)?;
        let tx = conn.transaction().map_err(err)?;
        let fp = fingerprint(kind, payload);
        // A removed device's record stays removed; it cannot publish itself back in.
        if kind == KIND_DEVICE {
            let dead: Option<bool> = tx
                .query_row(
                    "SELECT deleted<>0 FROM sync_records WHERE kind=?1 AND key=?2",
                    params![kind, key],
                    |r| r.get(0),
                )
                .optional()
                .map_err(err)?;
            if dead == Some(true) {
                return Ok(false);
            }
        }
        let same: bool = tx
            .query_row(
                "SELECT fp=?3 AND deleted=0 FROM sync_records WHERE kind=?1 AND key=?2",
                params![kind, key, fp],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?
            .unwrap_or(false);
        if same {
            return Ok(false);
        }
        let hlc = Self::next_hlc(&tx, &device)?;
        write_record(&tx, kind, key, &hlc, &device, false, &fp, payload)?;
        tx.commit().map_err(err)?;
        Ok(true)
    }

    pub fn sync_record(&self, kind: &str, key: &str) -> Result<Option<(String, Value)>> {
        let conn = self.lock_connection()?;
        let row: Option<(i64, String, String)> = conn
            .query_row(
                "SELECT deleted,hlc,payload FROM sync_records WHERE kind=?1 AND key=?2",
                params![kind, key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(err)?;
        Ok(row
            .filter(|r| r.0 == 0)
            .map(|(_, hlc, payload)| (hlc, serde_json::from_str(&payload).unwrap_or(Value::Null))))
    }

    /// Check a selected envelope without reading its ciphertext again.
    pub fn sync_sealed_current(&self, key: &str, origin: &str, hlc: &str) -> Result<bool> {
        self.lock_connection()?
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sync_records
             WHERE kind=?1 AND key=?2 AND origin=?3 AND hlc=?4 AND deleted=0)",
                params![KIND_SEALED, key, origin, hlc],
                |row| row.get(0),
            )
            .map_err(err)
    }

    pub fn sync_records_of_kind(&self, kind: &str) -> Result<Vec<(String, String, Value)>> {
        let conn = self.lock_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT key,hlc,payload FROM sync_records WHERE kind=?1 AND deleted=0 ORDER BY key",
            )
            .map_err(err)?;
        let rows = stmt
            .query_map([kind], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or(Value::Null),
                ))
            })
            .map_err(err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(err)
    }

    /// The one sync group ("Your devices"). Created on first use; devices that
    /// join adopt it. Shaped so an account id can replace it later.
    pub fn sync_group_id(&self) -> Result<String> {
        let conn = self.lock_connection()?;
        if let Some(id) = meta_get(&conn, "group_id")? {
            return Ok(id);
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        meta_set(&conn, "group_id", &id)?;
        Ok(id)
    }

    pub fn sync_group_id_if_any(&self) -> Result<Option<String>> {
        let conn = self.lock_connection()?;
        meta_get(&conn, "group_id")
    }

    pub fn sync_adopt_group(&self, id: &str) -> Result<()> {
        let conn = self.lock_connection()?;
        match meta_get(&conn, "group_id")? {
            Some(existing) if existing != id => {
                Err("this device already belongs to another sync group".into())
            }
            _ => meta_set(&conn, "group_id", id),
        }
    }

    /// Delete a device or sealed record (membership changes). A tombstone,
    /// so it replicates; nothing else is touched.
    pub fn sync_delete_local(&self, kind: &str, key: &str) -> Result<bool> {
        if kind != KIND_DEVICE && kind != KIND_SEALED && kind != KIND_REMOVAL {
            return Err(
                "only device, removal and sealed-secret records are deleted directly".into(),
            );
        }
        let mut conn = self.lock_connection()?;
        let device = sync_device_id_in(&conn)?;
        let tx = conn.transaction().map_err(err)?;
        let existing: Option<(i64, String)> = tx
            .query_row(
                "SELECT deleted,payload FROM sync_records WHERE kind=?1 AND key=?2",
                params![kind, key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(err)?;
        let Some((0, payload)) = existing else {
            return Ok(false);
        };
        let hlc = Self::next_hlc(&tx, &device)?;
        write_record(
            &tx,
            kind,
            key,
            &hlc,
            &device,
            true,
            "",
            &serde_json::from_str(&payload).unwrap_or(Value::Null),
        )?;
        tx.commit().map_err(err)?;
        Ok(true)
    }

    /// True when the device was removed from the group.
    pub fn sync_device_removed(&self, device_id: &str) -> Result<bool> {
        let conn = self.lock_connection()?;
        // A removal is permanent: the marker outlives the tombstone and no later
        // record can clear it.
        Ok(meta_get(&conn, &format!("removed:{device_id}"))?.is_some())
    }

    /// Records that could not be written into the live tables (kept, not deleted).
    pub fn sync_unmaterialized(&self) -> Result<Vec<String>> {
        let conn = self.lock_connection()?;
        let mut stmt = conn
            .prepare("SELECT key FROM sync_meta WHERE key LIKE 'unmat:%'")
            .map_err(err)?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    /// Received changes that wait to be written here, for the person. Without the source
    /// matches: those are hints that wait for their song and change nothing one can see.
    pub fn sync_unapplied_changes(&self) -> Result<usize> {
        let hint = format!("unmat:{KIND_PLAYBACK_SOURCE}|");
        let markers = self.sync_unmaterialized()?;
        Ok(markers.iter().filter(|m| !m.starts_with(&hint)).count())
    }

    /// Try again to write the records that failed earlier (a newer app version,
    /// a track that has arrived since). Returns how many are still unwritten.
    pub fn sync_retry_unmaterialized(&self) -> Result<usize> {
        self.sync_retry_unmaterialized_with_changes()
            .map(|(remaining, _, _)| remaining)
    }

    /// How many are still unwritten, whether folders or sections changed, and what
    /// the records written now may have changed on an open page.
    pub fn sync_retry_unmaterialized_with_changes(&self) -> Result<(usize, bool, ShownChange)> {
        let mut organization_changed = false;
        // Playlists first, then their entries, then what depends on the entries.
        let mut markers = self.sync_unmaterialized()?;
        let stage = |marker: &str| {
            let kind = marker.trim_start_matches("unmat:");
            if kind.starts_with(&format!("{KIND_NOTE}|")) {
                3
            } else if kind.starts_with("section-assignments") {
                2
            } else if kind.starts_with("entries|") || kind.starts_with(&format!("{KIND_ENTRY}|")) {
                1
            } else {
                0
            }
        };
        markers.sort_by_key(|marker| stage(marker));
        let waiting = markers.clone();
        let mut rebuilt = HashSet::new();
        for marker in markers {
            // Earlier work in this pass may already have resolved it.
            if self.sync_meta(&marker)?.is_none() {
                continue;
            }
            let Some((kind, key)) = marker.trim_start_matches("unmat:").split_once('|') else {
                continue;
            };
            if matches!(kind, "section-assignments" | "section-assignments-all") {
                let playlist = (kind == "section-assignments").then_some(key);
                if let Ok(changed) = self.materialize_playlist_section_assignments(playlist) {
                    organization_changed |= changed;
                    self.sync_delete_meta(&marker)?;
                }
                continue;
            }
            let touched = if kind == "entries" || kind == KIND_ENTRY {
                // Entries are written by rebuilding their playlist.
                let pid = key.split_once('/').map(|(p, _)| p).unwrap_or(key);
                if self.postponed(pid) || !rebuilt.insert(pid.to_owned()) {
                    continue;
                }
                // On failure the transaction retains the original markers.
                // Promoting an individual marker to a batch without a baseline
                // would lose evidence of removals on the next attempt.
                if self.rebuild_playlist_entries(pid).is_ok() {
                    match self.materialize_playlist_section_assignments(Some(pid)) {
                        Ok(changed) => organization_changed |= changed,
                        Err(_) => {
                            self.sync_set_meta(&format!("unmat:section-assignments|{pid}"), "1")?
                        }
                    }
                    self.replay_entry_notes(pid)?;
                }
                continue;
            } else {
                vec![(kind.to_owned(), key.to_owned())]
            };
            organization_changed |= self.sync_materialize(&touched)?;
            // A marker for a record that no longer exists has nothing to write.
            let exists: bool = self
                .lock_connection()?
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sync_records WHERE kind=?1 AND key=?2)",
                    params![kind, key],
                    |r| r.get(0),
                )
                .map_err(err)?;
            if !exists {
                self.sync_delete_meta(&marker)?;
            }
        }
        let left = self.sync_unmaterialized()?;
        let mut shown = ShownChange::default();
        let still: HashSet<&String> = left.iter().collect();
        for marker in waiting.iter().filter(|marker| !still.contains(marker)) {
            if let Some((kind, key)) = marker.trim_start_matches("unmat:").split_once('|') {
                shown.add(kind, key);
            }
        }
        Ok((left.len(), organization_changed, shown))
    }

    /// Deleted records still inside the 30-day window, newest first.
    pub fn sync_trash(&self) -> Result<Vec<TrashItem>> {
        let cutoff = chrono::Utc::now().timestamp_millis() - TRASH_DAYS * 24 * 3600 * 1000;
        let conn = self.lock_connection()?;
        let mut stmt = conn
            .prepare(
                "SELECT kind,key,hlc,payload FROM sync_records WHERE deleted=1 AND fp<>'compacted' AND hlc>=?1 AND kind<>?2 ORDER BY hlc DESC",
            )
            .map_err(err)?;
        let rows = stmt
            .query_map(params![format_hlc(cutoff, 0, ""), KIND_HISTORY], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(err)?;
        let mut out = Vec::new();
        for row in rows {
            let (kind, key, hlc, payload) = row.map_err(err)?;
            let payload: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
            let Some(wall) = trashed_at(&kind, &hlc, &payload) else {
                continue;
            };
            let label = ["name", "label", "title"]
                .iter()
                .find_map(|k| payload[k].as_str().or_else(|| payload["track"][k].as_str()))
                .unwrap_or(&key)
                .to_owned();
            out.push(TrashItem {
                kind,
                key,
                label,
                deleted_at_ms: wall,
            });
        }
        Ok(out)
    }

    /// Bring a trashed record back; the restore is an ordinary newer write, so it syncs.
    pub fn sync_restore(&self, kind: &str, key: &str) -> Result<()> {
        let payload = {
            let mut conn = self.lock_connection()?;
            let device = sync_device_id_in(&conn)?;
            let tx = conn.transaction().map_err(err)?;
            let row: Option<(i64, String, String)> = tx
                .query_row(
                    "SELECT deleted,payload,hlc FROM sync_records WHERE kind=?1 AND key=?2",
                    params![kind, key],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(err)?;
            let Some((1, raw, previous)) = row else {
                return Err("That item is not in the Trash".into());
            };
            let payload: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
            if trashed_at(kind, &previous, &payload).is_none() {
                return Err("That item cannot be restored".into());
            }
            // A tombstone proves absence only at collection time. Never
            // capture a subsequent recreation as the restore's baseline.
            let recreated = match kind {
                KIND_NOTE => match Self::note_target(&tx, &payload, key)? {
                    Some((target, local)) => Self::note_revision(&tx, &target, &local)?.is_some(),
                    None => false, // schedule_text records absence until resolution
                },
                KIND_BOOKMARK => Self::bookmark_revision(&tx, key)?.is_some(),
                _ => false,
            };
            if recreated {
                return Err("This item has been recreated. Sync before restoring it.".into());
            }
            extend_lineage(&tx, kind, key, &previous)?;
            let hlc = Self::next_hlc(&tx, &device)?;
            write_record(
                &tx,
                kind,
                key,
                &hlc,
                &device,
                false,
                &fingerprint(kind, &payload),
                &payload,
            )?;
            if matches!(kind, KIND_NOTE | KIND_BOOKMARK) {
                Self::schedule_text(&tx, kind, key, &payload)?;
            }
            tx.commit().map_err(err)?;
            payload
        };
        let _ = payload;
        self.sync_materialize(&[(kind.to_owned(), key.to_owned())])
            .map(|_| ())
    }

    pub fn sync_delete_meta(&self, key: &str) -> Result<()> {
        self.lock_connection()?
            .execute("DELETE FROM sync_meta WHERE key=?1", [key])
            .map(|_| ())
            .map_err(err)
    }

    /// Clear a queued operation only if this is still the version acknowledged.
    pub fn sync_delete_meta_if(&self, key: &str, expected: &str) -> Result<bool> {
        self.lock_connection()?
            .execute(
                "DELETE FROM sync_meta WHERE key=?1 AND value=?2",
                [key, expected],
            )
            .map(|changed| changed != 0)
            .map_err(err)
    }

    /// Meta keys that start with `prefix` (no wildcards in the prefix).
    pub fn sync_meta_keys(&self, prefix: &str) -> Result<Vec<String>> {
        let conn = self.lock_connection()?;
        let mut stmt = conn
            .prepare("SELECT key FROM sync_meta WHERE substr(key,1,?1)=?2")
            .map_err(err)?;
        let rows = stmt
            .query_map(params![prefix.len() as i64, prefix], |r| {
                r.get::<_, String>(0)
            })
            .map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    pub fn sync_meta(&self, key: &str) -> Result<Option<String>> {
        let conn = self.lock_connection()?;
        meta_get(&conn, key)
    }

    /// Commit withdrawal and replacement of our queued ciphertext together.
    /// The same slot may now belong to a different sender.
    pub fn sync_set_sharing(
        &self,
        name: &str,
        value: &str,
        withdraw: impl Fn(&str, &str) -> bool,
    ) -> Result<()> {
        let mut conn = self.lock_connection()?;
        let device = sync_device_id_in(&conn)?;
        let tx = conn.transaction().map_err(err)?;
        meta_set(&tx, name, value)?;
        let slots = {
            let mut stmt = tx
                .prepare("SELECT key FROM sync_records WHERE kind=?1 AND origin=?2 AND deleted=0")
                .map_err(err)?;
            let rows = stmt
                .query_map(params![KIND_SEALED, device], |r| r.get::<_, String>(0))
                .map_err(err)?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(err)?
        };
        for key in slots {
            // Both provider/recipient and provider/sender/recipient.
            if let Some((provider, suffix)) = key.split_once('/') {
                if withdraw(provider, suffix.rsplit('/').next().unwrap_or_default()) {
                    let hlc = Self::next_hlc(&tx, &device)?;
                    write_record(
                        &tx,
                        KIND_SEALED,
                        &key,
                        &hlc,
                        &device,
                        true,
                        "",
                        &Value::Null,
                    )?;
                }
            }
        }
        tx.commit().map_err(err)
    }

    pub fn sync_set_meta(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.lock_connection()?;
        meta_set(&conn, key, value)
    }

    /// Retire acknowledged Trash payloads. A deletion stays at its original
    /// clock until explicitly superseded, so new links also learn of it.
    pub fn sync_compact(&self) -> Result<usize> {
        self.sync_compact_at(chrono::Utc::now().timestamp_millis())
    }

    /// [`Store::sync_compact`] at a given time. A tombstone also has to be
    /// older than [`TRASH_DAYS`]: until then it is the Trash entry.
    pub fn sync_compact_at(&self, now_ms: i64) -> Result<usize> {
        let cutoff = now_ms - TRASH_DAYS * 24 * 3600 * 1000;
        // A stopped link still holds a copy: only removing the device releases it.
        let mut peers: Vec<SyncPeer> = Vec::new();
        // Read link categories and acknowledgements under the
        // same writer as compaction, including concurrent reactivation.
        const BATCH: usize = 2000;
        let mut writer = self.lock_connection()?;
        scrub_history_tombstones(&writer)?;
        let conn = writer.transaction().map_err(err)?;
        for p in Self::sync_peers_in(&conn)? {
            if p.state == "active" || meta_get(&conn, &format!("removed:{}", p.peer_id))?.is_none()
            {
                peers.push(p);
            }
        }
        if peers.is_empty() {
            return Ok(0);
        }
        // Build this once, during compaction rather than on profile open. If
        // the optional index can't be added, the original scan still works.
        let _ = conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS sync_records_tombstones_hlc
             ON sync_records(hlc,kind,key) WHERE deleted=1 AND fp<>'compacted';",
        );
        // Move past unacknowledged rows as well. Wrap at the end to
        // reconsider keys that have since become eligible.
        let after: (String, String, String) = meta_get(&conn, "compact-after")?
            .map(|s| serde_json::from_str(&s).map_err(err))
            .transpose()?
            .unwrap_or_default();
        let mut stmt = conn
            .prepare(
                "SELECT r.kind,r.key,r.hlc,r.origin,o.seq FROM sync_records r
                 CROSS JOIN sync_outbox o ON o.kind=r.kind AND o.key=r.key
                 WHERE r.deleted=1 AND r.fp<>'compacted' AND (r.hlc,r.kind,r.key)>(?1,?2,?3)
                 AND r.hlc<?4 ORDER BY r.hlc,r.kind,r.key LIMIT ?5",
            )
            .map_err(err)?;
        let dead = stmt
            .query_map(
                params![
                    after.0,
                    after.1,
                    after.2,
                    format_hlc(cutoff.clamp(0, 9_999_999_999_999), 0, ""),
                    BATCH
                ],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                    ))
                },
            )
            .map_err(err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(err)?;
        drop(stmt);
        let sender = sync_device_id_in(&conn)?;
        let next = if dead.len() == BATCH {
            let (kind, key, hlc, _, _) = &dead[BATCH - 1];
            (hlc.clone(), kind.clone(), key.clone())
        } else {
            Default::default()
        };
        let mut removed = 0;
        for (kind, key, hlc, origin, seq) in dead {
            let name = stream(&kind, &key, true);
            let acked = parse_hlc(&hlc).is_some_and(|(wall, _, _)| wall < cutoff)
                && peers.iter().all(|peer| {
                    !stream_allowed(name, &peer.categories)
                        || acknowledged(&peer.vv, &sender, name, &origin, i64::MAX) >= seq
                });
            if acked && !materialization_pending(&conn, &kind, &key)? {
                removed += conn
                    .execute(
                        "UPDATE sync_records SET fp='compacted',
                         payload=CASE WHEN kind=?4 AND payload=?5 THEN payload ELSE 'null' END
                         WHERE kind=?1 AND key=?2 AND deleted=1 AND hlc=?3 AND fp<>'compacted'
                         AND NOT (kind='saved_track' AND EXISTS(SELECT 1 FROM sync_projection p
                             WHERE p.kind='saved_track' AND p.key=sync_records.key AND p.fp<>''))",
                        params![
                            kind,
                            key,
                            hlc,
                            KIND_HISTORY,
                            explicit_deletion().to_string()
                        ],
                    )
                    .map_err(err)?;
            }
        }
        if next != after {
            meta_set(
                &conn,
                "compact-after",
                &serde_json::to_string(&next).map_err(err)?,
            )?;
        }
        conn.commit().map_err(err)?;
        Ok(removed)
    }

    /// Merge remote ops (last writer wins), then write the winners into the
    /// live tables. Ops that fail validation are counted as rejected.
    pub fn sync_apply(&self, ops: &[SyncOp], categories: &[String]) -> Result<ApplyOutcome> {
        self.sync_apply_with(ops, categories, true)
    }

    /// Temporary per-link cooldown after repeated reversals of the same writes.
    pub fn sync_backing_off(&self, peer: &str) -> bool {
        self.sync_flips.lock().is_ok_and(|watch| {
            watch
                .paused
                .get(peer)
                .is_some_and(|until| *until > std::time::Instant::now())
        })
    }

    pub fn sync_admit_peer(&self, peer: &str) -> Result<()> {
        if self.sync_backing_off(peer) {
            return Err("Repeated sync changes. Retrying after a short pause.".into());
        }
        Ok(())
    }

    /// `collect` folds local edits into the change log first. A session that pages through a large
    /// library collects once, on its first batch: diffing the whole library for every 500 records
    /// made a first sync O(library x batches).
    /// Preserve quarantined ciphertext across permission changes. It is
    /// neither relayed nor acknowledged until accepted on an enabled link.
    pub fn sync_apply_peer_with(
        &self,
        peer: &str,
        connections_allowed: bool,
        ops: &[SyncOp],
        categories: &[String],
        collect: bool,
    ) -> Result<ApplyOutcome> {
        self.sync_apply_peer_with_checked(
            peer,
            connections_allowed,
            ops,
            categories,
            collect,
            &|| Ok(()),
        )
    }

    pub fn sync_apply_peer_with_checked(
        &self,
        peer: &str,
        connections_allowed: bool,
        ops: &[SyncOp],
        categories: &[String],
        collect: bool,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<ApplyOutcome> {
        // Refuse a new session before collecting or accepting any records.
        // Always let in-flight pages finish. No receipt advances on backoff.
        if collect {
            self.sync_admit_peer(peer)?;
        }
        let includes_connections = categories.iter().any(|c| c == CATEGORY_CONNECTIONS);
        if !includes_connections {
            return self.sync_apply_with_checked(ops, categories, collect, check);
        }
        let pending_key = format!("connections-withheld:{peer}");
        if (!connections_allowed && !ops.iter().any(|op| op.kind == KIND_SEALED))
            || (connections_allowed && self.sync_meta(&pending_key)?.is_none())
        {
            return self.sync_apply_with_checked(ops, categories, collect, check);
        }
        let mut incoming = Vec::new();
        {
            let mut conn = self.lock_connection()?;
            let tx = conn.transaction().map_err(err)?;
            let mut held: BTreeMap<String, SyncOp> = meta_get(&tx, &pending_key)?
                .map(|v| serde_json::from_str(&v).map_err(err))
                .transpose()?
                .unwrap_or_default();
            if connections_allowed {
                // Quarantined entries are coalesced by key, not a complete
                // ordered page. Only normal delivery can advance the receipt.
                incoming.extend(held.into_values().map(|mut op| {
                    op.delivery = None;
                    op
                }));
                incoming.extend_from_slice(ops);
            } else {
                for op in ops {
                    if op.kind != KIND_SEALED {
                        incoming.push(op.clone());
                        continue;
                    }
                    if validate_op(op).is_err() {
                        continue;
                    }
                    let (wall, _, origin) = parse_hlc(&op.hlc).expect("validated");
                    if origin != op.origin
                        || wall - chrono::Utc::now().timestamp_millis() > MAX_CLOCK_SKEW_MS
                    {
                        continue;
                    }
                    if held.get(&op.key).map_or(true, |old| old.hlc < op.hlc) {
                        held.insert(op.key.clone(), op.clone());
                    }
                    Self::observe_hlc(&tx, &op.hlc)?;
                }

                tx.execute("INSERT INTO sync_meta(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=?2",
                    params![pending_key, serde_json::to_string(&held).map_err(err)?]).map_err(err)?;
            }
            check()?;
            tx.commit().map_err(err)?;
        }
        let outcome = self.sync_apply_with_checked(&incoming, categories, collect, check)?;
        if connections_allowed {
            let conn = self.lock_connection()?;
            conn.execute("DELETE FROM sync_meta WHERE key=?1", [&pending_key])
                .map_err(err)?;
        }
        Ok(outcome)
    }

    pub fn sync_apply_with(
        &self,
        ops: &[SyncOp],
        categories: &[String],
        collect: bool,
    ) -> Result<ApplyOutcome> {
        self.sync_apply_with_checked(ops, categories, collect, &|| Ok(()))
    }

    fn sync_apply_with_checked(
        &self,
        ops: &[SyncOp],
        categories: &[String],
        collect: bool,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<ApplyOutcome> {
        let (mut outcome, touched) =
            self.sync_apply_records_checked(ops, categories, collect, check)?;
        if !touched.is_empty() {
            outcome.playlist_organization_changed |= self.sync_materialize(&touched)?;
            for (kind, key) in &touched {
                outcome.shown.add(kind, key);
            }
        }
        Ok(outcome)
    }

    /// First stage of an apply: merge the incoming records into `sync_records`
    /// (each chunk with its pending-materialization markers). Nothing reaches the
    /// live tables until `sync_materialize`.
    #[allow(clippy::type_complexity)]
    #[cfg(test)]
    fn sync_apply_records(
        &self,
        ops: &[SyncOp],
        categories: &[String],
        collect: bool,
    ) -> Result<(ApplyOutcome, Vec<(String, String)>)> {
        self.sync_apply_records_checked(ops, categories, collect, &|| Ok(()))
    }

    #[allow(clippy::type_complexity)]
    fn sync_apply_records_checked(
        &self,
        ops: &[SyncOp],
        categories: &[String],
        collect: bool,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<(ApplyOutcome, Vec<(String, String)>)> {
        // Fold in local edits first so they take part in the merge.
        let mut outcome = ApplyOutcome::default();
        if collect {
            (_, outcome.playlist_organization_changed, outcome.shown) =
                self.sync_retry_unmaterialized_with_changes()?;
            self.collect_after_retry()?;
        }
        let mut touched: Vec<(String, String)> = Vec::new();
        let domain_kinds: Vec<&'static str> = self
            .sync_domains
            .lock()
            .map_err(err)?
            .iter()
            .map(|domain| domain.kind())
            .collect();
        // Short transactions: the writer is released every APPLY_CHUNK ops so a large
        // incoming batch does not hold up every other request behind it.
        // Never acknowledge past a rejected operation in the same stream,
        // including across transaction boundaries.
        let mut blocked = HashSet::new();
        let mut flips = Vec::new();
        for chunk in ops.chunks(APPLY_CHUNK) {
            let mut conn = self.lock_connection()?;
            check()?;
            let device = sync_device_id_in(&conn)?;
            let tx = conn.transaction().map_err(err)?;
            let now = chrono::Utc::now().timestamp_millis();
            let verifier = self.sync_verifier.lock().map_err(err)?.clone();
            // Incoming writes must not overwrite an unpublished local edit.
            let oversized: HashSet<(String, String)> = meta_get(&tx, "local-limit-keys")?
                .map(|s| serde_json::from_str(&s).map_err(err))
                .transpose()?
                .unwrap_or_default();
            let mut precollected = HashSet::new();
            let mut bindings = None;
            // A quarantined prefix has no delivery tag. The authenticated
            // page following it still identifies the immediate sender.
            let source = ops
                .iter()
                .find_map(|op| op.delivery.as_ref())
                .map(|(peer, _)| peer);
            if let Some(peer) = source {
                tx.execute("INSERT INTO temp.sync_source VALUES(?1)", [peer])
                    .map_err(err)?;
            }
            for op in chunk {
                let name = stream(&op.kind, &op.key, op.deleted);
                if stream_allowed(name, categories) && is_newer_setting(op, now) {
                    // Nothing to store or apply. Acknowledge it, or everything after
                    // it in this stream would be sent again on every exchange.
                    if !blocked.contains(&(name, op.origin.as_str())) {
                        acknowledge(&tx, op, name)?;
                    }
                    continue;
                }
                if validate_op(op).is_err()
                    || !stream_allowed(name, categories)
                    || (!oversized.is_empty()
                        && oversized.contains(&(op.kind.clone(), op.key.clone())))
                {
                    if blocked.insert((name, op.origin.as_str())) {
                        record_rejection(&tx, op, name)?;
                    }
                    outcome.rejected += 1;
                    continue;
                }
                if !op.deleted && op.kind == KIND_DEVICE {
                    if let Some(check) = &verifier {
                        if !check(&op.kind, &op.key, &op.payload) {
                            if blocked.insert((name, op.origin.as_str())) {
                                record_rejection(&tx, op, name)?;
                            }
                            outcome.rejected += 1;
                            continue;
                        }
                    }
                }
                let (wall, _, origin) = parse_hlc(&op.hlc).expect("validated");
                if wall - now > MAX_CLOCK_SKEW_MS || origin != op.origin {
                    if blocked.insert((name, op.origin.as_str())) {
                        record_rejection(&tx, op, name)?;
                    }
                    outcome.rejected += 1;
                    if wall - now > MAX_CLOCK_SKEW_MS {
                        outcome.skewed += 1;
                    }
                    continue;
                }
                Self::observe_hlc(&tx, &op.hlc)?;

                if matches!(op.kind.as_str(), KIND_NOTE | KIND_BOOKMARK) {
                    // Even a stale carrier may be the first delivery of this version.
                    if let Some(text) = &op.archived_text {
                        Self::save_wire_version(&tx, &op.kind, &op.key, text)?;
                    }
                    Self::archive_versions(&tx, &op.kind, &op.key, &op.payload)?;
                    Self::recollect_text(&tx, &device, op)?;
                }
                let entry_playlist = (op.kind == KIND_ENTRY)
                    .then(|| op.key.split_once('/').map(|(pid, _)| pid.to_owned()))
                    .flatten();
                if let Some(pid) = &entry_playlist {
                    // Local edits to this playlist that no collection has recorded yet
                    // must become records before incoming entries are merged: rebuilding
                    // the playlist from records would otherwise replace them.
                    if precollected.insert(pid.clone())
                        && meta_get(&tx, &format!("unmat:entries|{pid}"))?.is_none()
                    {
                        self.collect_playlist_entries_in(&tx, &device, pid, None)?;
                    }
                }
                let fp = if op.deleted {
                    String::new()
                } else {
                    fingerprint(&op.kind, &op.payload)
                };
                let current: Option<(String, String, String, bool)> = tx
                    .prepare_cached(
                        "SELECT hlc,origin,fp,deleted FROM sync_records WHERE kind=?1 AND key=?2",
                    )
                    .map_err(err)?
                    .query_row(params![op.kind, op.key], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, i64>(3)? != 0))
                    })
                    .optional()
                    .map_err(err)?;
                if current.is_none()
                    && !op.deleted
                    && (op.kind == KIND_DEVICE || op.kind == KIND_REMOVAL)
                {
                    let held: i64 = tx
                        .query_row(
                            "SELECT COUNT(*) FROM sync_records WHERE kind IN (?1,?2) AND deleted=0",
                            params![KIND_DEVICE, KIND_REMOVAL],
                            |r| r.get(0),
                        )
                        .map_err(err)?;
                    if held >= MAX_DEVICE_RECORDS {
                        // Make room by dropping the oldest record nobody confirmed.
                        let mut stmt = tx
                            .prepare(
                                "SELECT kind,key FROM sync_records WHERE kind IN (?1,?2) AND deleted=0 ORDER BY hlc",
                            )
                            .map_err(err)?;
                        let all: Vec<(String, String)> = stmt
                            .query_map(params![KIND_DEVICE, KIND_REMOVAL], |r| {
                                Ok((r.get(0)?, r.get(1)?))
                            })
                            .map_err(err)?
                            .collect::<std::result::Result<_, _>>()
                            .map_err(err)?;
                        drop(stmt);
                        let mut evicted = false;
                        for (k, key) in all {
                            // The service verifies certificates after this page.
                            // A later op (including a probe echo) must not evict
                            // one we just receipted, even across apply chunks.
                            if k == KIND_REMOVAL
                                && touched
                                    .iter()
                                    .any(|(kind, id)| kind == KIND_REMOVAL && id == &key)
                            {
                                continue;
                            }
                            if !record_protected(&tx, &device, &k, &key)? {
                                tx.execute(
                                    "DELETE FROM sync_records WHERE kind=?1 AND key=?2",
                                    params![k, key],
                                )
                                .map_err(err)?;
                                evicted = true;
                                break;
                            }
                        }
                        if !evicted {
                            if blocked.insert((name, op.origin.as_str())) {
                                record_rejection(&tx, op, name)?;
                            }
                            outcome.rejected += 1;
                            continue;
                        }
                    }
                }
                if !blocked.contains(&(name, op.origin.as_str())) {
                    acknowledge(&tx, op, name)?;
                }
                let mut losing_text = None;
                let mut prior = lineage(&tx, &op.kind, &op.key)?;
                let mut incoming: Vec<_> = op.base.iter().chain(&op.ancestors).cloned().collect();
                if let Some((hlc, cur_origin, cur_fp, cur_dead)) = &current {
                    let differs = *cur_fp != fp || *cur_dead != op.deleted;
                    // An edit made with this device's current version in view
                    // replaces it; only an edit made without it is concurrent.
                    let descendant = covers_clock(&incoming, hlc);
                    let sequential = descendant || covers_clock(&prior, &op.hlc);
                    // A hub can be the first replica to see both branches.
                    let preserve_text = matches!(op.kind.as_str(), KIND_NOTE | KIND_BOOKMARK)
                        && !*cur_dead
                        && !op.deleted
                        && *cur_origin != op.origin;
                    let cross = differs
                        && !sequential
                        && (preserve_text || (*cur_origin == device && op.origin != device));
                    // History session IDs are immutable. A device collecting an
                    // old session for the first time may stamp it after its deletion.
                    let stale = if op.kind == KIND_HISTORY && *cur_dead != op.deleted {
                        *cur_dead
                    } else {
                        *hlc >= op.hlc
                    };
                    if stale {
                        outcome.stale += 1;
                        if cross && *hlc != op.hlc {
                            outcome.conflicts += 1;
                            // The stored edit won. Preserve the incoming text.
                            if !*cur_dead && !op.deleted {
                                let winner = serde_json::from_str(cur_fp).unwrap_or(Value::Null);
                                if let Some(text) = loser_text(&op.kind, &op.payload, &winner) {
                                    let name = device_name_in(&tx, &op.origin)?;
                                    if Self::keep_both_texts(
                                        &tx, &op.kind, &op.key, &text, &name, &device,
                                    )? {
                                        let mut merged = lineage(&tx, &op.kind, &op.key)?;
                                        merged.push(op.hlc.clone());
                                        merged.extend(incoming);
                                        save_lineage(&tx, &op.kind, &op.key, merged)?;
                                        touched.push((op.kind.clone(), op.key.clone()));
                                    }
                                }
                            }
                        }
                        continue;
                    }
                    if differs && *cur_origin == device && op.origin != device && flips.len() < 2048
                    {
                        if let Some((peer, _)) = &op.delivery {
                            use std::hash::{Hash, Hasher};
                            let mut hash = std::collections::hash_map::DefaultHasher::new();
                            (peer, &op.kind, &op.key, cur_fp, cur_dead, &fp, op.deleted)
                                .hash(&mut hash);
                            flips.push((peer.clone(), op.kind.clone(), hash.finish()));
                        }
                    }
                    if cross {
                        outcome.conflicts += 1;
                        // The incoming edit won. Preserve the stored text.
                        if !*cur_dead && !op.deleted {
                            let old: Option<String> = tx
                                .query_row(
                                    "SELECT payload FROM sync_records WHERE kind=?1 AND key=?2",
                                    params![op.kind, op.key],
                                    |r| r.get(0),
                                )
                                .optional()
                                .map_err(err)?;
                            let old: Value = old
                                .and_then(|text| serde_json::from_str(&text).ok())
                                .unwrap_or(Value::Null);
                            if let Some(text) = loser_text(&op.kind, &old, &op.payload) {
                                let name = device_name_in(&tx, cur_origin)?;
                                losing_text = Some((text, name));
                            }
                        }
                    }
                    if descendant || losing_text.is_some() || *cur_dead || op.deleted {
                        incoming.push(hlc.clone());
                        incoming.append(&mut prior);
                    }
                }
                write_record(
                    &tx,
                    &op.kind,
                    &op.key,
                    &op.hlc,
                    &op.origin,
                    op.deleted,
                    &fp,
                    &op.payload,
                )?;
                if matches!(op.kind.as_str(), KIND_NOTE | KIND_BOOKMARK) {
                    save_lineage(&tx, &op.kind, &op.key, incoming)?;
                }
                // Remember local representations that cannot equal the wire
                // record. Do this atomically with acceptance, before retries.
                // A real membership change (including a successful un-save)
                // clears the exception via sync_projection_membership.
                if op.kind == KIND_SAVED_TRACK {
                    let local = if op.deleted {
                        fingerprint(KIND_SAVED_TRACK, &json!({"trackId":op.key}))
                    } else {
                        String::new()
                    };
                    tx.prepare_cached("INSERT OR REPLACE INTO sync_projection(kind,key,fp)
                        SELECT 'saved_track',id,?2 FROM catalog_listings WHERE id=?1 AND
                        ((?3 AND id=recording_id AND in_library=1) OR (NOT ?3 AND id<>recording_id))")
                        .map_err(err)?.execute(params![op.key,local,op.deleted]).map_err(err)?;
                } else if op.kind == KIND_PLAYLIST_SOURCE && !op.deleted {
                    if bindings.is_none() {
                        bindings = Some(local_playlist_sources(&tx)?);
                    }
                    if let Some(provider) = bindings.as_ref().and_then(|m| m.get(&op.key)) {
                        let local = fingerprint(KIND_PLAYLIST_SOURCE, &json!(provider));
                        if local != fp {
                            tx.execute("INSERT OR REPLACE INTO sync_projection(kind,key,fp) VALUES(?1,?2,?3)",params![op.kind,op.key,local]).map_err(err)?;
                        }
                    }
                }
                // The record is durable now but not yet in the live tables. Mark
                // it in the same transaction so an interruption before
                // `sync_materialize` can never look like a local deletion.
                if let Some(marker) = pending_marker(&op.kind, &op.key, &domain_kinds) {
                    if let Some(pid) = &entry_playlist {
                        // The local state this batch was merged against; the rebuild
                        // compares it to detect an edit that raced in afterwards.
                        if meta_get(&tx, &marker)?.is_none() {
                            let base =
                                serde_json::to_string(&local_entry_list(&tx, pid)?).map_err(err)?;
                            meta_set(&tx, &format!("entries-base|{pid}"), &base)?;
                            let state = if self.postponed(pid) { "deferred" } else { "1" };
                            meta_set(&tx, &marker, state)?;
                        }
                    } else if matches!(op.kind.as_str(), KIND_NOTE | KIND_BOOKMARK) {
                        Self::schedule_text(&tx, &op.kind, &op.key, &op.payload)?;
                    } else {
                        meta_set(&tx, &marker, "1")?;
                    }
                }
                if let Some((text, name)) = losing_text {
                    Self::keep_both_texts(&tx, &op.kind, &op.key, &text, &name, &device)?;
                }
                outcome.applied += 1;
                touched.push((op.kind.clone(), op.key.clone()));
            }
            if source.is_some() {
                tx.execute("DELETE FROM temp.sync_source", [])
                    .map_err(err)?;
            }
            // Roll back records and their delivery receipts together if access changed.
            check()?;
            tx.commit().map_err(err)?;
            drop(conn);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        if !flips.is_empty() {
            let report = self
                .sync_flips
                .lock()
                .map_err(err)?
                .observe(&flips, std::time::Instant::now());
            if !report.is_empty() {
                eprintln!(
                    "Device sync paused for five minutes after repeated reversals {report:?}"
                );
            }
        }
        Ok((outcome, touched))
    }

    /// Publish the combined edit, its pending marker and conflict receipt
    /// together. A crash before materialization must preserve both texts.
    fn keep_both_texts(
        conn: &Connection,
        kind: &str,
        key: &str,
        loser: &str,
        device: &str,
        me: &str,
    ) -> Result<bool> {
        let (previous, winner): (String, String) = conn
            .query_row(
                "SELECT hlc,payload FROM sync_records WHERE kind=?1 AND key=?2 AND deleted=0",
                params![kind, key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(err)?;
        let mut payload: Value = serde_json::from_str(&winner).map_err(err)?;
        if !Self::append_conflict_text(conn, kind, key, &mut payload, loser, device)? {
            return Ok(false);
        }
        let hlc = Self::next_hlc(conn, me)?;
        write_record(
            conn,
            kind,
            key,
            &hlc,
            me,
            false,
            &fingerprint(kind, &payload),
            &payload,
        )?;
        extend_lineage(conn, kind, key, &previous)?;
        Self::schedule_text(conn, kind, key, &payload)?;
        Ok(true)
    }

    // Separate from the rotating receipt log. Keep both originals even
    // after the user saves a resolution or the receipt ages out.
    fn save_wire_version(conn: &Connection, kind: &str, key: &str, text: &str) -> Result<()> {
        conn.prepare_cached(
            "INSERT OR IGNORE INTO sync_wire_versions(domain,wire_key,content) VALUES(?1,?2,?3)",
        )
        .map_err(err)?
        .execute(params![kind, key, text])
        .map_err(err)?;
        Ok(())
    }

    fn archive_versions(conn: &Connection, kind: &str, key: &str, p: &Value) -> Result<()> {
        if let Some(versions) = p["conflictTexts"].as_array() {
            for text in versions.iter().filter_map(Value::as_str) {
                Self::save_wire_version(conn, kind, key, text)?;
            }
        }
        let local_key = if kind == KIND_NOTE {
            let Some((target, k)) = Self::note_target(conn, p, key)? else {
                // Retain the wire copy until the playlist occurrence arrives.
                return Ok(());
            };
            format!("{target}|{k}")
        } else {
            key.to_owned()
        };
        conn.prepare_cached("INSERT OR IGNORE INTO sync_text_versions(domain,local_key,content)
          SELECT domain,?3,content FROM sync_wire_versions WHERE domain=?1 AND wire_key=?2 AND local_key IS NULL")
          .map_err(err)?.execute(params![kind,key,local_key]).map_err(err)?;
        conn.prepare_cached("UPDATE sync_wire_versions SET local_key=?3 WHERE domain=?1 AND wire_key=?2 AND local_key IS NULL")
          .map_err(err)?.execute(params![kind,key,local_key]).map_err(err)?;
        Ok(())
    }

    // Called within the transaction that publishes the combined payload.
    fn append_conflict_text(
        conn: &Connection,
        kind: &str,
        key: &str,
        payload: &mut Value,
        loser: &str,
        device: &str,
    ) -> Result<bool> {
        let field = if kind == KIND_NOTE { "body" } else { "note" };
        let current = payload[field].as_str().unwrap_or_default().to_owned();
        let label = payload["label"]
            .as_str()
            .or_else(|| payload["name"].as_str())
            .unwrap_or_default()
            .to_owned();
        if current.contains(loser.trim()) {
            return Ok(false);
        }
        let combined = format!("{current}\n\nNote (from {device}):\n{loser}");
        let limit = if kind == KIND_NOTE {
            notes::MAX_NOTE_BODY_CHARS
        } else {
            bookmarks::MAX_BOOKMARK_NOTE_CHARS
        };
        let fits = combined.chars().count() <= limit;
        let mut candidate = payload.clone();
        candidate[field] = Value::String(combined);
        if fits && candidate.to_string().len() <= MAX_PAYLOAD_BYTES {
            *payload = candidate;
        } else {
            candidate[field] = Value::String(current.clone());
            candidate["conflictTexts"] = json!([loser, current]);
            Self::archive_versions(conn, kind, key, &candidate)?;
            // Optional payload metadata lets upgraded peers recover both
            // originals. A large track snapshot may leave room only locally.
            if candidate.to_string().len() <= MAX_PAYLOAD_BYTES {
                *payload = candidate;
            }
        }
        conn.execute(
            "INSERT INTO sync_conflicts(at,kind,key,label,other_device,kept_both) VALUES(?1,?2,?3,?4,?5,?6)",
            params![
                chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                kind,
                key,
                label,
                device,
                1_i64
            ],
        )
        .map_err(err)?;
        conn.execute(
            "DELETE FROM sync_conflicts WHERE id NOT IN (SELECT id FROM sync_conflicts ORDER BY id DESC LIMIT 200)",
            [],
        )
        .map_err(err)?;
        Ok(true)
    }

    /// The newest resolved conflicts (most recent first) and how many are on record.
    pub fn sync_conflict_log(&self, limit: usize) -> Result<(i64, Vec<Value>)> {
        let conn = self.lock_read_connection()?;
        let total: i64 = conn
            .query_row("SELECT COUNT(*) FROM sync_conflicts", [], |r| r.get(0))
            .map_err(err)?;
        let mut stmt = conn
            .prepare("SELECT at,kind,label,other_device,kept_both FROM sync_conflicts ORDER BY id DESC LIMIT ?1")
            .map_err(err)?;
        let rows = stmt
            .query_map([limit as i64], |r| {
                Ok(
                    json!({"at": r.get::<_, String>(0)?, "kind": r.get::<_, String>(1)?,
                          "label": r.get::<_, String>(2)?, "otherDevice": r.get::<_, String>(3)?,
                          "keptBoth": r.get::<_, i64>(4)? != 0}),
                )
            })
            .map_err(err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(err)?;
        Ok((total, rows))
    }

    // ------------------------------------------------------------ peers

    pub fn sync_peer(&self, peer_id: &str) -> Result<Option<SyncPeer>> {
        Ok(self
            .sync_peers()?
            .into_iter()
            .find(|p| p.peer_id == peer_id))
    }

    pub fn sync_peers(&self) -> Result<Vec<SyncPeer>> {
        let conn = self.lock_connection()?;
        Self::sync_peers_in(&conn)
    }

    fn sync_peers_in(conn: &Connection) -> Result<Vec<SyncPeer>> {
        let mut stmt = conn
            .prepare("SELECT peer_id,name,categories,state,role,vv,last_sync_at,conflicts_resolved,last_error FROM sync_peers ORDER BY name")
            .map_err(err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(SyncPeer {
                    peer_id: r.get(0)?,
                    name: r.get(1)?,
                    categories: serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default(),
                    state: r.get(3)?,
                    role: r.get(4)?,
                    vv: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default(),
                    last_sync_at: r.get(6)?,
                    conflicts_resolved: r.get(7)?,
                    last_error: r.get(8)?,
                })
            })
            .map_err(err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(err)
    }

    /// Create or reactivate a link. Forget cached outbound progress until
    /// the peer reports fresh receipts. Durable inbound receipts survive.
    pub fn sync_peer_activate(
        &self,
        peer_id: &str,
        name: &str,
        categories: &[String],
        role: &str,
    ) -> Result<()> {
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        let encoded = serde_json::to_string(categories).map_err(err)?;
        tx.execute(
                "INSERT INTO sync_peers(peer_id,name,categories,state,role,vv) VALUES(?1,?2,?3,'active',?4,'{}')
                 ON CONFLICT(peer_id) DO UPDATE SET name=?2,categories=?3,state='active',role=?4,vv='{}',last_error=NULL",
                params![peer_id,name,encoded,role],
            ).map_err(err)?;
        tx.commit().map_err(err)
    }

    /// Drop everything kept for a device's former keys, before other keys are pinned
    /// for the same id: trust, hub grants, its token binding and delivery receipts.
    /// Library data stays; the next exchange compares everything again.
    pub fn sync_retire_identity(&self, peer_id: &str) -> Result<()> {
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        for name in [
            "member",
            "approved",
            "seq",
            "hubgrant",
            "introduced",
            "link",
            "admit",
            "admit-redeemed",
            "stop-notice",
        ] {
            tx.execute(
                "DELETE FROM sync_meta WHERE key=?1",
                [format!("{name}:{peer_id}")],
            )
            .map_err(err)?;
        }
        for sql in [
            "DELETE FROM sync_receipts WHERE sender=?1",
            "DELETE FROM sync_rejections WHERE sender=?1",
            "UPDATE sync_peers SET state='stopped',vv='{}' WHERE peer_id=?1",
        ] {
            tx.execute(sql, [peer_id]).map_err(err)?;
        }
        tx.commit().map_err(err)
    }

    pub fn sync_peer_stop(&self, peer_id: &str) -> Result<bool> {
        Ok(self
            .lock_connection()?
            .execute(
                "UPDATE sync_peers SET state='stopped' WHERE peer_id=?1",
                [peer_id],
            )
            .map_err(err)?
            > 0)
    }

    /// Record the stopped row, its owner and a new local notice together.
    pub fn sync_record_peer_stop(
        &self,
        peer_id: &str,
        reason: &str,
        stop: SyncPeerStop<'_>,
    ) -> Result<()> {
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        let state: String = tx
            .query_row(
                "SELECT state FROM sync_peers WHERE peer_id=?1",
                [peer_id],
                |row| row.get(0),
            )
            .map_err(err)?;
        let owner_key = format!("stopped-by:{peer_id}");
        let owner = meta_get(&tx, &owner_key)?;
        let removed = meta_get(&tx, &format!("removed:{peer_id}"))?.is_some()
            || (state == "stopped" && owner.as_deref() == Some("removed"));
        if !matches!(stop, SyncPeerStop::Removed) && removed {
            return Ok(());
        }
        // Legacy stopped rows with no owner are local stops. Provenance
        // on an active row, however, may be from a previous stop.
        if matches!(stop, SyncPeerStop::Remote)
            && state == "stopped"
            && owner.as_deref() != Some("them")
        {
            return Ok(());
        }
        let owner = match stop {
            SyncPeerStop::Local { .. } => "us",
            SyncPeerStop::Remote => "them",
            SyncPeerStop::Removed => "removed",
        };
        tx.execute(
            "UPDATE sync_peers SET state='stopped',last_error=?2 WHERE peer_id=?1",
            params![peer_id, reason],
        )
        .map_err(err)?;
        meta_set(&tx, &owner_key, owner)?;
        if let SyncPeerStop::Local {
            notice: Some(notice),
        } = stop
        {
            meta_set(&tx, &format!("stop-notice:{peer_id}"), notice)?;
        }
        tx.commit().map_err(err)
    }

    /// Resume only a current stop. An incoming exchange may resume a stop
    /// attributed to its caller, never an independent local stop or removal.
    pub fn sync_peer_resume(
        &self,
        peer_id: &str,
        remote: bool,
        check: impl Fn() -> Result<()>,
    ) -> Result<bool> {
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        check()?;
        let owner_key = format!("stopped-by:{peer_id}");
        let owner = meta_get(&tx, &owner_key)?;
        if meta_get(&tx, &format!("removed:{peer_id}"))?.is_some()
            || owner.as_deref() == Some("removed")
            || (remote && owner.as_deref() != Some("them"))
        {
            return Ok(false);
        }
        let changed = tx.execute(
            "UPDATE sync_peers SET state='active',last_error=NULL WHERE peer_id=?1 AND state='stopped'",
            [peer_id],
        ).map_err(err)? > 0;
        if changed {
            tx.execute("DELETE FROM sync_meta WHERE key=?1", [&owner_key])
                .map_err(err)?;
        }
        // Stop raises its generation before it tries to write the row.
        // A concurrent Stop either aborts this transaction or writes after it.
        check()?;
        tx.commit().map_err(err)?;
        Ok(changed)
    }

    /// A rejected resume may explain itself while its original stop still owns the row.
    pub fn sync_peer_resume_error(
        &self,
        peer_id: &str,
        reason: &str,
        check: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        check()?;
        if meta_get(&tx, &format!("removed:{peer_id}"))?.is_none()
            && meta_get(&tx, &format!("stopped-by:{peer_id}"))?.as_deref() != Some("removed")
        {
            tx.execute(
                "UPDATE sync_peers SET last_error=?2 WHERE peer_id=?1 AND state='stopped'",
                params![peer_id, reason],
            )
            .map_err(err)?;
        }
        tx.commit().map_err(err)
    }

    pub fn sync_peer_progress(
        &self,
        peer_id: &str,
        peer_vv: Option<&BTreeMap<String, String>>,
        conflicts: i64,
        error: Option<&str>,
    ) -> Result<()> {
        let at = chrono::Utc::now().to_rfc3339();
        let conn = self.lock_connection()?;
        if let Some(vv) = peer_vv {
            let me = sync_device_id_in(&conn)?;
            let mut valid = BTreeMap::new();
            for (name, origin, latest) in streams(&conn)? {
                let seen = acknowledged(vv, &me, &name, &origin, latest);
                if seen > 0 {
                    valid.insert(cursor(&me, &name, &origin), seen.to_string());
                }
            }
            // Even a peer without rejection reporting proves non-delivery
            // when its next vector still lacks an offered stream prefix.
            let warning = format!("unacked:{peer_id}");
            let offer = format!("offered:{peer_id}");
            let mut missed = BTreeMap::new();
            for key in [&warning, &offer] {
                if let Some(raw) = meta_get(&conn, key)? {
                    for (key, seq) in
                        serde_json::from_str::<BTreeMap<String, i64>>(&raw).map_err(err)?
                    {
                        if valid
                            .get(&key)
                            .and_then(|v| v.parse::<i64>().ok())
                            .unwrap_or(0)
                            < seq
                            && conn
                                .query_row(
                                    "SELECT EXISTS(SELECT 1 FROM sync_outbox WHERE seq=?1)",
                                    [seq],
                                    |r| r.get::<_, bool>(0),
                                )
                                .map_err(err)?
                        {
                            missed.insert(key, seq);
                        }
                    }
                }
            }
            conn.execute(
                "DELETE FROM sync_meta WHERE key IN (?1,?2)",
                params![warning, offer],
            )
            .map_err(err)?;
            if !missed.is_empty() {
                meta_set(
                    &conn,
                    &warning,
                    &serde_json::to_string(&missed).map_err(err)?,
                )?;
            }
            for key in [LIBRARY_ENABLED, "@connections-enabled"] {
                if let Some(value) = vv.get(key).filter(|v| matches!(v.as_str(), "~0" | "~1")) {
                    valid.insert(key.to_string(), value.clone());
                }
            }

            conn.execute(
                "UPDATE sync_peers SET vv=?2 WHERE peer_id=?1",
                params![peer_id, serde_json::to_string(&valid).map_err(err)?],
            )
            .map_err(err)?;
        }
        conn.execute(
            "UPDATE sync_peers SET conflicts_resolved=conflicts_resolved+?2,
             last_sync_at=CASE WHEN ?3 IS NULL THEN ?4 ELSE last_sync_at END,last_error=?3 WHERE peer_id=?1",
            params![peer_id, conflicts, error, at],
        )
        .map_err(err)?;
        Ok(())
    }
}

#[cfg(test)]
thread_local! {static PRECOLLECTIONS:std::cell::Cell<usize>=const {std::cell::Cell::new(0)};}

/// When a record was trashed, if the owner may still bring it back: what the Trash
/// lists and what it restores. A tombstone kept longer serves held removals only.
fn trashed_at(kind: &str, hlc: &str, payload: &Value) -> Option<i64> {
    let cutoff = chrono::Utc::now().timestamp_millis() - TRASH_DAYS * 24 * 3600 * 1000;
    let (wall, _, _) = parse_hlc(hlc)?;
    // A record another recording replaced (a merge or the radio-song conversion) is not a deletion.
    (LIBRARY_KINDS.contains(&kind)
        && kind != KIND_SETTING
        && wall >= cutoff
        && !payload.is_null()
        && !payload["replacedBy"].is_string())
    .then_some(wall)
}

/// Put one batch of lost plays back. False means the failure is worth retrying.
fn restore_lost(
    domain: &dyn SyncDomain,
    lost: &mut Vec<(String, Value)>,
    unreadable: &mut usize,
) -> bool {
    let result = domain.restore(lost);
    lost.clear();
    match result {
        Ok(skipped) => {
            *unreadable += skipped;
            true
        }
        Err(error) => {
            eprintln!("play history recovery will be retried: {error}");
            false
        }
    }
}

/// (entry id, track id, occurrence id) of a playlist's local rows in order.
fn local_entry_list(conn: &Connection, pid: &str) -> Result<Vec<(String, String, String)>> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT COALESCE(m.entry_id,e.occurrence_id),e.listing_id,e.occurrence_id
             FROM playlist_ordered_entries e
             LEFT JOIN sync_entry_ids m ON m.playlist_id=e.collection_id AND m.occurrence_id=e.occurrence_id
             WHERE e.collection_id=?1 ORDER BY e.position",
        )
        .map_err(err)?;
    let rows = stmt
        .query_map([pid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(err)?;
    rows.collect::<std::result::Result<_, _>>().map_err(err)
}

/// Optional entry data, addressed by exact listing on the wire and local
/// recording in the database. Missing recordings cannot supply links.
fn radio_observations(conn: &Connection) -> Result<HashMap<String, Vec<String>>> {
    let mut links = HashMap::<String, Vec<String>>::new();
    let mut stmt = conn
        .prepare(
            "SELECT l.id,f.observation FROM radio_favorite_links f
        JOIN recordings r ON r.id=f.recording_id JOIN catalog_listings l ON l.recording_id=r.id
        ORDER BY f.observation",
        )
        .map_err(err)?;
    let mut rows = stmt.query([]).map_err(err)?;
    while let Some(row) = rows.next().map_err(err)? {
        let key: String = row.get(1).map_err(err)?;
        if Store::valid_radio_observation(&key) {
            links.entry(row.get(0).map_err(err)?).or_default().push(key);
        }
    }
    Ok(links)
}

/// Playlist entries a guest added (`false`: since added by the host), by
/// (playlist, listing). Travels with the entry so a paired device keeps it.
fn guest_entry_marks(conn: &Connection) -> Result<HashMap<(String, String), bool>> {
    let mut stmt = conn
        .prepare_cached("SELECT collection_id,listing_id,guest FROM playlist_guest_entries")
        .map_err(err)?;
    let rows = stmt
        .query_map([], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?)))
        .map_err(err)?;
    rows.collect::<std::result::Result<_, _>>().map_err(err)
}

/// Where the superseded clock of a note or bookmark record is remembered.
fn base_meta_key(kind: &str, key: &str) -> String {
    format!("base|{kind}|{key}")
}

const MAX_LINEAGE_ORIGINS: usize = MAX_DEVICE_RECORDS as usize;

fn lineage(conn: &Connection, kind: &str, key: &str) -> Result<Vec<String>> {
    if !matches!(kind, KIND_NOTE | KIND_BOOKMARK) {
        return Ok(Vec::new());
    }
    let mut clocks: Vec<_> = meta_get(conn, &base_meta_key(kind, key))?
        .into_iter()
        .collect();
    if let Some(raw) = meta_get(conn, &format!("ancestors|{kind}|{key}"))? {
        clocks.extend(serde_json::from_str::<Vec<String>>(&raw).map_err(err)?);
    }
    // Protocol 2 stores can still have multiple entries for the same author.
    compact_lineage(&mut clocks);
    Ok(clocks)
}

fn predecessor_author(clock: &str) -> Option<&str> {
    let (_, counter, origin) = parse_hlc(clock)?;
    (clock.len() <= 128 && counter <= MAX_HLC_COUNTER && !origin.is_empty()).then_some(origin)
}

// next_hlc strictly increases on a device. For one record, observing a
// version therefore covers earlier writes by that author only. The current
// write is carried separately in SyncOp.hlc.
fn covers_clock(clocks: &[String], clock: &str) -> bool {
    let Some((_, _, author)) = parse_hlc(clock) else {
        return false;
    };
    clocks.iter().any(|seen| {
        seen.as_str() >= clock && parse_hlc(seen).is_some_and(|(_, _, origin)| origin == author)
    })
}

fn compact_lineage(clocks: &mut Vec<String>) {
    clocks.sort_unstable_by(|a, b| b.cmp(a));
    let mut authors = HashSet::new();
    clocks
        .retain(|h| predecessor_author(h).is_some_and(|author| authors.insert(author.to_owned())));
    // Device churn beyond the group limit loses evidence, never infers it.
    clocks.truncate(MAX_LINEAGE_ORIGINS);
}

fn extend_lineage(conn: &Connection, kind: &str, key: &str, previous: &str) -> Result<()> {
    if !matches!(kind, KIND_NOTE | KIND_BOOKMARK) {
        return Ok(());
    }
    let mut clocks = lineage(conn, kind, key)?;
    clocks.insert(0, previous.to_owned());
    save_lineage(conn, kind, key, clocks)
}

fn save_lineage(conn: &Connection, kind: &str, key: &str, mut clocks: Vec<String>) -> Result<()> {
    let base = base_meta_key(kind, key);
    let older = format!("ancestors|{kind}|{key}");
    compact_lineage(&mut clocks);
    if let Some((first, rest)) = clocks.split_first() {
        meta_set(conn, &base, first)?;
        meta_set(conn, &older, &serde_json::to_string(rest).map_err(err)?)
    } else {
        conn.execute(
            "DELETE FROM sync_meta WHERE key IN (?1,?2)",
            params![base, older],
        )
        .map_err(err)?;
        Ok(())
    }
}

fn materialization_pending(conn: &Connection, kind: &str, key: &str) -> Result<bool> {
    if meta_get(conn, &format!("unmat:{kind}|{key}"))?.is_some() {
        return Ok(true);
    }
    if kind == KIND_ENTRY {
        if let Some((pid, _)) = key.split_once('/') {
            return Ok(meta_get(conn, &format!("unmat:entries|{pid}"))?.is_some());
        }
    }
    Ok(false)
}

/// The `unmat:` marker that protects a just-received record until
/// `sync_materialize` has written it into the live tables (and cleared it).
/// Only kinds whose materialization reports its outcome through that marker
/// qualify; anything else would never be cleared.
fn pending_marker(kind: &str, key: &str, domain_kinds: &[&str]) -> Option<String> {
    match kind {
        KIND_PLAYLIST_SECTION_ASSIGNMENT => {
            let (pid, _) = key.split_once('/')?;
            Some(format!("unmat:section-assignments|{pid}"))
        }
        KIND_ENTRY => {
            let (pid, _) = key.split_once('/')?;
            Some(format!("unmat:entries|{pid}"))
        }
        KIND_SETTING
        | KIND_BOOKMARK
        | KIND_SAVED_TRACK
        | KIND_PASTED_LYRICS
        | KIND_PLAYBACK_SOURCE
        | KIND_RADIO
        | KIND_SIDEBAR
        | KIND_SAVED_ENTITY
        | KIND_PLAYLIST
        | KIND_PLAYLIST_ORGANIZATION
        | KIND_NOTE => Some(format!("unmat:{kind}|{key}")),
        other if domain_kinds.contains(&other) => Some(format!("unmat:{other}|{key}")),
        _ => None,
    }
}

/// Record how far this sender got; also for a record that is deliberately not stored.
fn acknowledge(conn: &Connection, op: &SyncOp, name: &str) -> Result<()> {
    let Some((sender, seq)) = op.delivery.as_ref().filter(|(_, seq)| *seq > 0) else {
        return Ok(());
    };
    conn.prepare_cached(
        "DELETE FROM sync_rejections WHERE sender=?1 AND stream=?2 AND origin=?3 AND seq<=?4",
    )
    .map_err(err)?
    .execute(params![sender, name, op.origin, seq])
    .map_err(err)?;
    conn.prepare_cached(
        "INSERT INTO sync_receipts(sender,stream,origin,seq) VALUES(?1,?2,?3,?4)
         ON CONFLICT(sender,stream,origin) DO UPDATE SET seq=MAX(seq,excluded.seq)",
    )
    .map_err(err)?
    .execute(params![sender, name, op.origin, seq])
    .map_err(err)?;
    Ok(())
}

fn record_rejection(conn: &Connection, op: &SyncOp, name: &str) -> Result<()> {
    if let Some((sender, seq)) = &op.delivery {
        conn.execute(
            "INSERT OR REPLACE INTO sync_rejections(sender,stream,origin,seq) VALUES(?1,?2,?3,?4)",
            params![sender, name, op.origin, seq],
        )
        .map_err(err)?;
    }
    Ok(())
}

fn receipts(conn: &Connection, sender: Option<&str>) -> Result<BTreeMap<String, String>> {
    let mut stmt = conn
        .prepare("SELECT sender,stream,origin,seq FROM sync_receipts WHERE ?1 IS NULL OR sender=?1")
        .map_err(err)?;
    let rows = stmt
        .query_map([sender], |r| {
            Ok((
                cursor(
                    &r.get::<_, String>(0)?,
                    &r.get::<_, String>(1)?,
                    &r.get::<_, String>(2)?,
                ),
                r.get::<_, i64>(3)?.to_string(),
            ))
        })
        .map_err(err)?;
    rows.collect::<rusqlite::Result<_>>().map_err(err)
}

fn streams(conn: &Connection) -> Result<Vec<(String, String, i64)>> {
    let mut stmt = conn
        .prepare("SELECT stream,origin,latest FROM sync_streams")
        .map_err(err)?;
    let rows = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(err)?;
    rows.collect::<rusqlite::Result<_>>().map_err(err)
}

fn acknowledged(
    vv: &BTreeMap<String, String>,
    sender: &str,
    name: &str,
    origin: &str,
    latest: i64,
) -> i64 {
    vv.get(&cursor(sender, name, origin))
        .and_then(|v| v.parse().ok())
        .filter(|n| (0..=latest).contains(n))
        .unwrap_or(0)
}

const PENDING_SQL: &str = "SELECT o.seq,r.kind,r.key,r.hlc,r.deleted,r.payload,v.content
             FROM sync_outbox o LEFT JOIN sync_wire_versions v ON o.kind='archive' AND v.id=o.key
             CROSS JOIN sync_records r ON r.kind=coalesce(v.domain,o.kind) AND r.key=coalesce(v.wire_key,o.key)
             WHERE o.stream=?1 AND o.origin=?2 AND o.seq>?3 ORDER BY o.seq LIMIT 1";

fn saved_track_payload(payload: &Value) -> Option<Track> {
    serde_json::from_value::<Track>(payload["track"].clone())
        .ok()
        .filter(|track| track.provider != "local")
}

/// A device record is protected once someone confirmed it here (or it is this
/// device); a removal record once it has been applied.
fn record_protected(conn: &Connection, me: &str, kind: &str, key: &str) -> Result<bool> {
    if kind == KIND_REMOVAL {
        return Ok(meta_get(conn, &format!("removed:{key}"))?.is_some());
    }
    Ok(key == me
        || meta_get(conn, &format!("member:{key}"))?.is_some()
        || meta_get(conn, &format!("approved:{key}"))?.is_some())
}

pub(super) fn meta_get(conn: &Connection, key: &str) -> Result<Option<String>> {
    conn.prepare_cached("SELECT value FROM sync_meta WHERE key=?1")
        .map_err(err)?
        .query_row([key], |r| r.get(0))
        .optional()
        .map_err(err)
}

pub(crate) fn meta_set(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.prepare_cached(
        "INSERT INTO sync_meta(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=?2",
    )
    .map_err(err)?
    .execute(params![key, value])
    .map_err(err)?;
    Ok(())
}

/// The text a concurrent edit would lose: a note's body, or a bookmark's note.
fn loser_text(kind: &str, payload: &Value, winner: &Value) -> Option<String> {
    if kind == KIND_BOOKMARK && payload["name"] != winner["name"] {
        if let Some(name) = payload["name"].as_str() {
            return Some(format!(
                "Bookmark: {name}\n{}",
                payload["note"].as_str().unwrap_or_default()
            ));
        }
    }
    let field = match kind {
        KIND_NOTE => "body",
        KIND_BOOKMARK => "note",
        _ => return None,
    };
    payload[field]
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
}

/// The name a device gave itself (its synced device record), else a plain fallback.
fn device_name_in(conn: &Connection, device: &str) -> Result<String> {
    let payload: Option<String> = conn
        .query_row(
            "SELECT payload FROM sync_records WHERE kind=?1 AND key=?2",
            params![KIND_DEVICE, device],
            |r| r.get(0),
        )
        .optional()
        .map_err(err)?;
    Ok(payload
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|p| p["name"].as_str().map(str::to_owned))
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "another device".into()))
}

pub(super) fn sync_device_id_in(conn: &Connection) -> Result<String> {
    if let Some(id) = meta_get(conn, "device_id")? {
        return Ok(id);
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    meta_set(conn, "device_id", &id)?;
    Ok(id)
}

#[allow(clippy::too_many_arguments)]
fn write_record(
    conn: &Connection,
    kind: &str,
    key: &str,
    hlc: &str,
    origin: &str,
    deleted: bool,
    fp: &str,
    payload: &Value,
) -> Result<()> {
    // Neither history nor sealed secrets have Trash restore. Never relay
    // ciphertext or playback details as part of a deletion.
    let mut body = if deleted
        && (kind == KIND_SEALED || (kind == KIND_HISTORY && *payload != explicit_deletion()))
    {
        "null".to_owned()
    } else {
        payload.to_string()
    };
    // A legacy live record may predate the payload limit. Its deletion
    // must still travel even when we cannot offer a Trash restore.
    if deleted && body.len() > payload_limit(kind) {
        body = "null".into();
    }
    if key.is_empty() || key.len() > MAX_KEY_BYTES || body.len() > payload_limit(kind) {
        return Err(format!(
            "Cannot sync {kind}. The record exceeds the 256 KiB payload or 512-byte key limit."
        ));
    }
    conn.prepare_cached(
        "INSERT INTO sync_records(kind,key,hlc,origin,deleted,fp,payload) VALUES(?1,?2,?3,?4,?5,?6,?7)
         ON CONFLICT(kind,key) DO UPDATE SET hlc=?3,origin=?4,deleted=?5,fp=?6,payload=?7",
    )
    .map_err(err)?
    .execute(params![kind, key, hlc, origin, deleted as i64, fp, body])
    .map_err(err)?;
    if matches!(kind, KIND_NOTE | KIND_BOOKMARK) {
        // An archive can precede the first write. Move its delivery into the
        // new author's receipt stream when the winner changes authors.
        conn.execute(
            "INSERT OR REPLACE INTO sync_outbox(kind,key,origin,stream)
            SELECT 'archive',v.id,?3,?1 FROM sync_wire_versions v
            LEFT JOIN sync_outbox o ON o.kind='archive' AND o.key=CAST(v.id AS TEXT)
            WHERE v.domain=?1 AND v.wire_key=?2 AND (o.origin IS NULL OR o.origin<>?3)",
            params![kind, key, origin],
        )
        .map_err(err)?;
    }
    // The sender's sequence, unlike the origin's HLC, is monotone even
    // when this write is an old operation arriving late through a relay.
    conn.prepare_cached(
        "INSERT OR REPLACE INTO sync_outbox(kind,key,origin,stream) VALUES(?1,?2,?3,?4)",
    )
    .map_err(err)?
    .execute(params![kind, key, origin, stream(kind, key, deleted)])
    .map_err(err)?;
    Ok(())
}

/// Follow a replaced track to where it ended up. True when that is another
/// track saved here, or one the user really deleted. False for a cycle and for
/// anything this device does not know (yet): the old copy then has to stay.
/// So does one with details entered here: the replacement does not carry them.
fn replacement_settled(conn: &Connection, id: &str, target: &str) -> Result<bool> {
    const MAX_STEPS: usize = 64;
    let edited_here: Option<bool> = conn
        .prepare_cached("SELECT manual_metadata<>'{}' FROM recordings WHERE id=?1")
        .map_err(err)?
        .query_row([id], |r| r.get(0))
        .optional()
        .map_err(err)?;
    if edited_here == Some(true) {
        return Ok(false);
    }
    let mut seen = HashSet::from([id.to_owned()]);
    let mut current = target.to_owned();
    while seen.len() <= MAX_STEPS && seen.insert(current.clone()) {
        let listing: Option<(String, bool)> = conn
            .prepare_cached("SELECT recording_id,in_library=1 FROM catalog_listings WHERE id=?1")
            .map_err(err)?
            .query_row([&current], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .map_err(err)?;
        let saved = match listing {
            Some((recording, _)) if recording != current => {
                current = recording;
                continue;
            }
            Some((_, saved)) => saved,
            None => false,
        };
        let tombstone: Option<Value> = conn
            .prepare_cached(
                "SELECT payload FROM sync_records WHERE kind='saved_track' AND key=?1 AND deleted=1",
            )
            .map_err(err)?
            .query_row([&current], |r| r.get::<_, String>(0))
            .optional()
            .map_err(err)?
            .map(|text| serde_json::from_str(&text).unwrap_or(Value::Null));
        match tombstone {
            Some(payload) => match payload["replacedBy"].as_str() {
                Some(next) => current = next.to_owned(),
                // A compacted tombstone no longer says which kind it was.
                None => return Ok(saved || payload.is_object()),
            },
            None => return Ok(saved),
        }
    }
    Ok(false)
}

/// Never un-save something still in a playlist, favourited or backed by a file here.
fn unsave_unused_track(conn: &Connection, id: &str) -> Result<()> {
    conn.execute(
        "UPDATE catalog_listings SET in_library=0 WHERE id=?1
         AND NOT EXISTS(SELECT 1 FROM local_assets a WHERE a.recording_id=catalog_listings.recording_id)
         AND NOT EXISTS(SELECT 1 FROM collection_members m WHERE m.recording_id=catalog_listings.recording_id)
         AND NOT EXISTS(SELECT 1 FROM recordings r WHERE r.id=catalog_listings.recording_id AND r.favorite=1)",
        [id],
    )
    .map_err(err)?;
    Ok(())
}

/// Whether what the snapshot saw is still there. Publishing one removed since would save
/// it again on every device.
fn still_present(
    conn: &Connection,
    (kind, key): &(String, String),
    payload: &Value,
) -> Result<bool> {
    let exists = |sql: &str, values: &[&str]| -> Result<bool> {
        conn.prepare_cached(sql)
            .map_err(err)?
            .query_row(rusqlite::params_from_iter(values), |row| row.get(0))
            .map_err(err)
    };
    match kind.as_str() {
        KIND_PLAYLIST => exists(
            "SELECT EXISTS(SELECT 1 FROM collections WHERE id=?1 AND deleted_at IS NULL AND name=?2)",
            &[key, payload["name"].as_str().unwrap_or_default()],
        ),
        KIND_SAVED_TRACK => exists(
            "SELECT EXISTS(SELECT 1 FROM catalog_listings WHERE id=?1 AND id=recording_id AND in_library=1 AND provider<>'local')",
            &[key],
        ),
        KIND_SAVED_ENTITY => exists(
            "SELECT EXISTS(SELECT 1 FROM library_entity_saves WHERE id=?1)",
            &[key],
        ),
        KIND_ENTRY => {
            let Some((playlist, entry)) = key.split_once('/') else {
                return Ok(true);
            };
            let track = payload["trackId"].as_str().unwrap_or_default();
            // The entry id is the occurrence id unless a peer's was mapped.
            Ok(exists(
                "SELECT EXISTS(SELECT 1 FROM playlist_ordered_entries e JOIN collections c ON c.id=e.collection_id
                 WHERE e.occurrence_id=?2 AND e.collection_id=?1 AND e.listing_id=?3 AND c.deleted_at IS NULL
                 AND NOT EXISTS(SELECT 1 FROM sync_entry_ids x
                     WHERE x.playlist_id=?1 AND x.occurrence_id=?2 AND x.entry_id<>?2))",
                &[playlist, entry, track],
            )? || exists(
                "SELECT EXISTS(SELECT 1 FROM sync_entry_ids m JOIN playlist_ordered_entries e ON e.occurrence_id=m.occurrence_id
                 JOIN collections c ON c.id=e.collection_id
                 WHERE m.playlist_id=?1 AND m.entry_id=?2 AND e.collection_id=?1 AND e.listing_id=?3 AND c.deleted_at IS NULL)",
                &[playlist, entry, track],
            )?)
        }
        _ => Ok(true),
    }
}

// ------------------------------------------------------------ adapters: read

impl Store {
    /// The payload to publish for a snapshot record. Read only for records that
    /// changed, so memory does not grow with copies of every saved and listed track.
    /// `None`: the row is gone since the snapshot; the next pass sees the removal.
    fn sync_full_payload<'a>(
        &self,
        (kind, key): &(String, String),
        payload: &'a Value,
    ) -> Result<Option<Cow<'a, Value>>> {
        let mut full = payload.clone();
        match kind.as_str() {
            KIND_SAVED_TRACK | KIND_ENTRY => {
                #[cfg(test)]
                TRACK_READS.set(TRACK_READS.get() + 1);
                let conn = self.lock_read_connection()?;
                let mut stmt = conn
                    .prepare_cached(
                        "SELECT l.metadata,r.favorite,r.disposition,r.manual_metadata
                         FROM catalog_listings l JOIN recordings r ON r.id=l.recording_id WHERE l.id=?1",
                    )
                    .map_err(err)?;
                let mut rows = stmt
                    .query([payload["trackId"].as_str().unwrap_or_default()])
                    .map_err(err)?;
                let Some(row) = rows.next().map_err(err)? else {
                    return Ok(None);
                };
                full["track"] = self.sync_track_metadata(row, 0)?;
            }
            KIND_SAVED_ENTITY => {
                #[cfg(test)]
                ENTITY_READS.set(ENTITY_READS.get() + 1);
                let entity: Option<String> = self
                    .lock_read_connection()?
                    .prepare_cached("SELECT payload FROM library_entities WHERE id=?1")
                    .map_err(err)?
                    .query_row([key], |r| r.get(0))
                    .optional()
                    .map_err(err)?;
                full["entity"] = entity.map_or(Value::Null, |text| {
                    serde_json::from_str(&text).unwrap_or(Value::Null)
                });
            }
            _ => return Ok(Some(Cow::Borrowed(payload))),
        }
        Ok(Some(Cow::Owned(full)))
    }

    fn sync_snapshot(
        &self,
        skip_saved_tracks: bool,
        skip_playlist_entries: bool,
        skip_history: bool,
    ) -> Result<Snapshot> {
        let mut snap = Snapshot::default();
        // settings
        let settings = serde_json::to_value(self.settings()?).map_err(err)?;
        snap.kinds.insert(KIND_SETTING);
        let defaults = serde_json::to_value(Settings::default()).map_err(err)?;
        for key in SYNCED_SETTING_KEYS {
            if let Some(d) = defaults.get(key) {
                snap.setting_defaults.insert(key.to_owned(), d.clone());
            }
            if let Some(v) = settings.get(key) {
                snap.put(KIND_SETTING, key.to_owned(), v.clone());
            }
        }
        // The favorites playlist is one identity for the group. It is offered once it holds
        // something, so a device's empty default never out-votes the group's real one.
        let favorites = self
            .get_json_preference(FAVORITES_PREFERENCE)?
            .unwrap_or(Value::Null);
        if let Some((_, recorded)) = self.sync_record(KIND_SETTING, FAVORITES_KEY)? {
            snap.put(KIND_SETTING, FAVORITES_KEY.to_owned(), recorded);
        } else if let Some(id) = favorites[FAVORITES_KEY]
            .as_str()
            .filter(|id| !id.is_empty())
        {
            if self.favorites_playlist_with_tracks()?.is_some() {
                snap.put(KIND_SETTING, FAVORITES_KEY.to_owned(), json!(id));
            }
        }
        // bookmarks
        snap.kinds.insert(KIND_BOOKMARK);
        {
            let conn = self.lock_read_connection()?;
            let mut stmt = conn
                .prepare("SELECT id,recording_id,source_key,track_snapshot,position_seconds,name,note,created_at,updated_at FROM track_bookmarks")
                .map_err(err)?;
            let rows = stmt.query_map([], Self::bookmark_payload).map_err(err)?;
            for row in rows {
                let (id, payload) = row.map_err(err)?;
                snap.put(KIND_BOOKMARK, id, payload);
            }
        }
        // Only the user's text travels, never a cached provider response.
        snap.kinds.insert(KIND_PASTED_LYRICS);
        {
            let conn = self.lock_read_connection()?;
            let mut stmt = conn
                .prepare("SELECT key,value FROM settings WHERE key GLOB 'lyrics.choice.v1.*'")
                .map_err(err)?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(err)?;
            for row in rows {
                let (key, raw) = row.map_err(err)?;
                let Some(scope) = key
                    .strip_prefix("lyrics.choice.v1.")
                    .filter(|k| lower_hex_digest(k))
                else {
                    continue;
                };
                let Ok(value) = serde_json::from_str::<Value>(&raw) else {
                    continue;
                };
                if value["provider"] == "pasted"
                    && value["text"]
                        .as_str()
                        .is_some_and(Self::valid_pasted_lyrics)
                {
                    snap.put(KIND_PASTED_LYRICS, scope.to_owned(), value["text"].clone());
                }
            }
        }
        // radio stations
        snap.kinds.insert(KIND_RADIO);
        if let Some(Value::Array(items)) = self.get_json_preference("radioStations.v1")? {
            for item in items {
                if let Some(id) = item.get("id").and_then(Value::as_str) {
                    snap.put(KIND_RADIO, id.to_owned(), item.clone());
                }
            }
        }
        // playlist sections and names (absent until the user has made one)
        snap.kinds.insert(KIND_SIDEBAR);
        if let Some(layout @ Value::Object(_)) = self.get_json_preference(SIDEBAR_PREFERENCE)? {
            snap.put(KIND_SIDEBAR, SIDEBAR_KEY.to_owned(), layout);
        }
        self.snapshot_playlist_organization(&mut snap)?;
        // saved albums and artists
        snap.kinds.insert(KIND_SAVED_ENTITY);
        {
            let conn = self.lock_read_connection()?;
            let mut stmt = conn
                .prepare("SELECT id,kind,payload,explicit_saved FROM library_entity_saves")
                .map_err(err)?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                })
                .map_err(err)?;
            for row in rows {
                let (id, kind, payload, explicit) = row.map_err(err)?;
                let parse = |s: &str| serde_json::from_str::<Value>(s).unwrap_or(Value::Null);
                snap.put(
                    KIND_SAVED_ENTITY,
                    id,
                    json!({"kind":kind,"save":parse(&payload),"explicit":explicit}),
                );
            }
        }
        // saved single tracks (provider tracks only; files stay on their device)
        // Other kinds remain live: preferences and time-based playback-source
        // expiry must never inherit this shortcut; history has its own stamp.
        if !skip_saved_tracks {
            snap.kinds.insert(KIND_SAVED_TRACK);
            let conn = self.lock_read_connection()?;
            let mut stmt = conn
                .prepare(
                    "SELECT l.id
                 FROM catalog_listings l JOIN recordings r ON r.id=l.recording_id
                 WHERE l.in_library=1 AND l.id=l.recording_id AND l.provider!='local'",
                )
                .map_err(err)?;
            let mut rows = stmt.query([]).map_err(err)?;
            while let Some(row) = rows.next().map_err(err)? {
                let id: String = row.get(0).map_err(err)?;
                snap.put(KIND_SAVED_TRACK, id.clone(), json!({"trackId":id}));
            }
        }
        snap.kinds.insert(KIND_PLAYBACK_SOURCE);
        for (key, payload) in self.playback_source_records()? {
            snap.put(KIND_PLAYBACK_SOURCE, key, payload);
        }
        // domains owned by higher layers (play history)
        let domains: Vec<Arc<dyn SyncDomain>> = self.sync_domains.lock().map_err(err)?.clone();
        for domain in domains {
            if skip_history && domain.kind() == KIND_HISTORY {
                continue;
            }
            snap.kinds.insert(domain.kind());
            for (key, payload) in domain.snapshot()? {
                snap.put(domain.kind(), key, payload);
            }
        }
        self.snapshot_playlists(&mut snap, skip_playlist_entries)?;
        self.snapshot_notes(&mut snap)?;
        Ok(snap)
    }

    pub fn ordered_playlist_roots(&self) -> Result<BTreeSet<String>> {
        self.sync_meta(EXPLICIT_ROOT_ORDER)?
            .map(|value| serde_json::from_str(&value).map_err(err))
            .transpose()
            .map(|roots| roots.unwrap_or_default())
    }

    /// Keep a record of user-supplied root positions. Ordered-entry maintenance
    /// also creates placements, but those incidental positions stay local.
    pub fn save_playlist_hierarchy(
        &self,
        hierarchy: &burrata_core::playlist_hierarchy::PlaylistHierarchy,
    ) -> Result<()> {
        use burrata_core::playlist_hierarchy::PlaylistHierarchy;
        if self.sync_next_rebuild().is_some() {
            for list in &hierarchy.playlists {
                self.before_playlist_edit(&list.collection_id)?;
            }
        }
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        let prior: PlaylistHierarchy = read_playlist_hierarchy(&tx)?;
        let previous: BTreeMap<_, _> = prior
            .playlists
            .iter()
            .map(|p| (p.collection_id.clone(), p))
            .collect();
        let root_changed = hierarchy
            .playlists
            .iter()
            .filter(|p| p.folder_id.is_none())
            .any(|p| {
                previous.get(&p.collection_id).is_none_or(|before| {
                    before.folder_id.is_some() || before.position != p.position
                })
            });
        if root_changed {
            let root_ids: BTreeSet<_> = hierarchy
                .playlists
                .iter()
                .filter(|p| p.folder_id.is_none())
                .map(|p| &p.collection_id)
                .collect();
            meta_set(
                &tx,
                EXPLICIT_ROOT_ORDER,
                &serde_json::to_string(&root_ids).map_err(err)?,
            )?;
        }
        Self::capture_playlist_section_assignments(&tx, &prior, hierarchy)?;
        let encoded = serde_json::to_string(hierarchy).map_err(err)?;
        tx.execute("INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value WHERE settings.value != excluded.value", params![HIERARCHY_PREFERENCE, encoded]).map_err(err)?;
        tx.commit().map_err(err)
    }

    pub(super) fn capture_playlist_section_assignments(
        tx: &Transaction<'_>,
        before: &burrata_core::playlist_hierarchy::PlaylistHierarchy,
        after: &burrata_core::playlist_hierarchy::PlaylistHierarchy,
    ) -> Result<()> {
        let before = local_section_assignments(before);
        let mut changed = after
            .playlists
            .iter()
            .flat_map(|playlist| {
                playlist.occurrences.iter().map(|occurrence| {
                    (
                        (playlist.collection_id.as_str(), occurrence.id.as_str()),
                        occurrence.section_id.as_deref(),
                    )
                })
            })
            .filter(|(key, section)| before.get(key).copied() != *section)
            .peekable();
        // A removed or omitted occurrence is not an explicit section clear.
        if changed.peek().is_none() {
            return Ok(());
        }
        let device = sync_device_id_in(tx)?;
        for ((playlist, occurrence), section) in changed {
            if let Some(key) = live_section_assignment_key(tx, playlist, occurrence)? {
                Self::write_section_assignment(tx, &device, &key, section)?;
            }
        }
        Ok(())
    }

    fn write_section_assignment(
        conn: &Connection,
        device: &str,
        key: &str,
        section: Option<&str>,
    ) -> Result<()> {
        let payload = json!({"sectionId": section});
        let fp = fingerprint(KIND_PLAYLIST_SECTION_ASSIGNMENT, &payload);
        write_record(
            conn,
            KIND_PLAYLIST_SECTION_ASSIGNMENT,
            key,
            &Self::next_hlc(conn, device)?,
            device,
            false,
            &fp,
            &payload,
        )
    }

    /// Existing local assignments predate the wire kind. Seed once and never
    /// replace an existing winner, including an unapplied record or tombstone.
    fn seed_playlist_section_assignments(&self) -> Result<usize> {
        const SEEDED: &str = "playlist-section-assignments-seeded-v1";
        if self.sync_meta(SEEDED)?.is_some() {
            return Ok(0);
        }
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        if meta_get(&tx, SEEDED)?.is_some() {
            return Ok(0);
        }
        let hierarchy = read_playlist_hierarchy(&tx)?;
        let mut seeded = 0;
        let device = sync_device_id_in(&tx)?;
        for ((playlist, occurrence), section) in local_section_assignments(&hierarchy) {
            let Some(key) = live_section_assignment_key(&tx, playlist, occurrence)? else {
                continue;
            };
            let existing: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sync_records WHERE kind=?1 AND key=?2)",
                    params![KIND_PLAYLIST_SECTION_ASSIGNMENT, key],
                    |row| row.get(0),
                )
                .map_err(err)?;
            if !existing {
                Self::write_section_assignment(&tx, &device, &key, Some(section))?;
                seeded += 1;
            }
        }
        meta_set(&tx, SEEDED, "1")?;
        tx.commit().map_err(err)?;
        Ok(seeded)
    }

    fn snapshot_playlist_organization(&self, snap: &mut Snapshot) -> Result<()> {
        use burrata_core::playlist_hierarchy::PlaylistHierarchy;
        let Some(value) = self.get_json_preference(HIERARCHY_PREFERENCE)? else {
            return Ok(());
        };
        let mut hierarchy: PlaylistHierarchy = serde_json::from_value(value).map_err(err)?;
        let mut roots = self.ordered_playlist_roots()?;
        roots.retain(|id| {
            hierarchy
                .playlists
                .iter()
                .any(|placement| placement.folder_id.is_none() && &placement.collection_id == id)
        });
        hierarchy.playlists.retain(|placement| {
            placement.folder_id.is_some()
                || !placement.sections.is_empty()
                || roots.contains(&placement.collection_id)
        });
        for placement in &mut hierarchy.playlists {
            placement.occurrences.clear();
        }
        if !hierarchy.folders.is_empty()
            || !hierarchy.playlists.is_empty()
            || self
                .sync_record(KIND_PLAYLIST_ORGANIZATION, SIDEBAR_KEY)?
                .is_some()
        {
            let mut payload = serde_json::to_value(hierarchy).map_err(err)?;
            if !roots.is_empty() {
                payload["orderedRootIds"] = json!(roots);
            }
            snap.put(KIND_PLAYLIST_ORGANIZATION, SIDEBAR_KEY.to_owned(), payload);
        }
        Ok(())
    }

    fn apply_playlist_organization(&self, dead: bool, payload: &Value) -> Result<bool> {
        use burrata_core::playlist_hierarchy::{validate, PlaylistHierarchy, PlaylistPlacement};
        if dead {
            return Ok(false);
        }
        let mut incoming: PlaylistHierarchy =
            serde_json::from_value(payload.clone()).map_err(err)?;
        validate(&incoming)?;
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        let raw: Option<String> = tx
            .query_row(
                "SELECT value FROM settings WHERE key=?1",
                [HIERARCHY_PREFERENCE],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
        let local: PlaylistHierarchy = raw
            .map(|raw| serde_json::from_str(&raw))
            .transpose()
            .map_err(err)?
            .unwrap_or_default();
        let mut roots: BTreeSet<String> = payload
            .get("orderedRootIds")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(err)?
            .unwrap_or_default();
        roots.retain(|id| {
            incoming
                .playlists
                .iter()
                .any(|placement| placement.folder_id.is_none() && &placement.collection_id == id)
        });
        let root_changed = tx.execute(
            "INSERT INTO sync_meta(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value WHERE sync_meta.value != excluded.value",
            params![EXPLICIT_ROOT_ORDER, serde_json::to_string(&roots).map_err(err)?],
        ).map_err(err)? != 0;
        for placement in &mut incoming.playlists {
            placement.occurrences.clear();
        }
        for placement in local.playlists {
            if let Some(target) = incoming
                .playlists
                .iter_mut()
                .find(|remote| remote.collection_id == placement.collection_id)
            {
                target.occurrences = placement.occurrences;
                for occurrence in &mut target.occurrences {
                    if occurrence
                        .section_id
                        .as_ref()
                        .is_some_and(|id| !target.sections.iter().any(|section| &section.id == id))
                    {
                        occurrence.section_id = None;
                    }
                }
            } else if !placement.occurrences.is_empty() {
                incoming.playlists.push(PlaylistPlacement {
                    collection_id: placement.collection_id,
                    position: placement.position,
                    occurrences: placement
                        .occurrences
                        .into_iter()
                        .map(|mut occurrence| {
                            occurrence.section_id = None;
                            occurrence
                        })
                        .collect(),
                    ..PlaylistPlacement::default()
                });
            }
        }
        validate(&incoming)?;
        let encoded = serde_json::to_string(&incoming).map_err(err)?;
        let hierarchy_changed = tx.execute("INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value WHERE settings.value != excluded.value", params![HIERARCHY_PREFERENCE, encoded]).map_err(err)? != 0;
        tx.commit().map_err(err)?;
        Ok(root_changed || hierarchy_changed)
    }

    /// Sync needs listing and recording metadata. Hydrating local playback
    /// would query and stat files, and may run matching on the writer for
    /// every saved track and every playlist occurrence.
    fn sync_track_metadata(&self, row: &rusqlite::Row<'_>, column: usize) -> Result<Value> {
        let track: Track = decode(row.get(column).map_err(err)?)?;
        let values = (
            row.get(column + 1).map_err(err)?,
            row.get(column + 2).map_err(err)?,
            row.get(column + 3).map_err(err)?,
        );
        let (track, manual) = apply_hydration_metadata(track, values)?;
        serde_json::to_value(finish_hydration(
            self.hooks.as_ref(),
            track,
            manual,
            None,
            None,
        )?)
        .map_err(err)
    }

    pub fn list_collection_views(&self) -> Result<Vec<PlaylistCollectionView>> {
        let collections = self.list_collections()?;
        let conn = self.lock_read_connection()?;
        let mut sources = local_playlist_sources(&conn)?;
        let mut stmt = conn.prepare("SELECT key,json_extract(payload,'$') FROM sync_records WHERE kind=?1 AND deleted=0").map_err(err)?;
        let rows = stmt
            .query_map([KIND_PLAYLIST_SOURCE], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(err)?;
        for row in rows {
            let (id, provider) = row.map_err(err)?;
            if playlist_source(&provider).is_some() {
                sources.entry(id).or_insert(provider);
            }
        }
        Ok(collections
            .into_iter()
            .map(|collection| PlaylistCollectionView {
                can_undo_guest_removal: None,
                source_provider: sources.remove(&collection.id),
                collection,
            })
            .collect())
    }

    // Publish a rename of a replicated playlist in the same transaction as
    // the live edit. A reply selected before the edit can arrive at any time.
    pub(super) fn record_playlist_rename(conn: &Connection, id: &str, name: &str) -> Result<()> {
        let payload = json!({"name": name});
        let fp = fingerprint(KIND_PLAYLIST, &payload);
        let changed: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sync_records WHERE kind=?1 AND key=?2 AND (deleted<>0 OR fp<>?3))",
            params![KIND_PLAYLIST, id, fp], |r| r.get(0),
        ).map_err(err)?;
        if changed {
            let device = sync_device_id_in(conn)?;
            let hlc = Self::next_hlc(conn, &device)?;
            write_record(conn, KIND_PLAYLIST, id, &hlc, &device, false, &fp, &payload)?;
        }
        Ok(())
    }

    fn snapshot_playlists(&self, snap: &mut Snapshot, skip_entries: bool) -> Result<()> {
        snap.kinds.insert(KIND_PLAYLIST);
        // Even removing the last local binding must be observed as a deletion.
        snap.kinds.insert(KIND_PLAYLIST_SOURCE);
        let legacy: Vec<String> = {
            let conn = self.lock_read_connection()?;
            let mut stmt = conn
                .prepare(
                    "SELECT c.id FROM collections c
                 LEFT JOIN playlist_ordered_collections o ON o.collection_id=c.id
                 WHERE c.deleted_at IS NULL AND o.collection_id IS NULL
                       AND c.id != ?1 AND c.id NOT GLOB 'system:*'",
                )
                .map_err(err)?;
            let rows = stmt
                .query_map([DOWNLOADS_COLLECTION_ID], |row| row.get(0))
                .map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        for id in legacy {
            self.ensure_playlist_occurrence_ids(&id)?;
        }
        let device = self.sync_device_id()?;
        let conn = self.lock_read_connection()?;
        {
            let mut sources = local_playlist_sources(&conn)?;
            // Bindings are device-local. Preserve peer-authored grouping while its
            // playlist exists; absence of a binding here is not a remote deletion.
            // Locally authored groups still disappear when their binding is removed.
            // Only retain live records: a local binding below can repair a historical
            // erroneous tombstone, but a peer without that binding must not revive it.
            let mut shared = conn.prepare(
                "SELECT key,payload FROM sync_records WHERE kind=?1 AND deleted=0 AND origin != ?2",
            ).map_err(err)?;
            let rows = shared
                .query_map(params![KIND_PLAYLIST_SOURCE, device], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(err)?;
            for row in rows {
                let (id, payload) = row.map_err(err)?;
                let provider: String = serde_json::from_str(&payload).map_err(err)?;
                sources.entry(id).or_insert(provider);
            }
            let mut playlists = conn.prepare(
                "SELECT id,name FROM collections WHERE deleted_at IS NULL AND id != ?1 AND id NOT GLOB 'system:*'",
            ).map_err(err)?;
            let rows = playlists
                .query_map([DOWNLOADS_COLLECTION_ID], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(err)?;
            for row in rows {
                let (id, name) = row.map_err(err)?;
                // Keep grouping separate from playlist names. A peer without the original
                // local binding has no new grouping opinion, even if it renames the playlist.
                if let Some(provider) = sources.remove(&id) {
                    snap.put(KIND_PLAYLIST_SOURCE, id.clone(), json!(provider));
                }
                snap.put(KIND_PLAYLIST, id, json!({"name":name}));
            }
        }
        if skip_entries && !snap.kinds.contains(KIND_ENTRY) {
            // Omitting the kind also prevents the comparison from treating
            // entries absent from this partial snapshot as local deletions.
            return Ok(());
        }
        snap.kinds.insert(KIND_ENTRY);
        let marks = guest_entry_marks(&conn)?;
        let observations = radio_observations(&conn)?;
        let mut entries = conn.prepare(
            "SELECT e.collection_id,COALESCE(m.entry_id,e.occurrence_id),l.id,
                    CASE WHEN EXISTS(SELECT 1 FROM sync_moved_entries mv WHERE mv.playlist_id=e.collection_id AND mv.occurrence_id=e.occurrence_id AND mv.old_pos=json_extract(s.fp,'$.pos')) THEN NULL ELSE json_extract(s.fp,'$.pos') END
             FROM playlist_ordered_entries e
             JOIN collections c ON c.id=e.collection_id
             JOIN catalog_listings l ON l.id=e.listing_id
             JOIN recordings r ON r.id=l.recording_id
             LEFT JOIN sync_entry_ids m ON m.playlist_id=e.collection_id AND m.occurrence_id=e.occurrence_id
             LEFT JOIN sync_records s ON s.kind=?1 AND s.key=(e.collection_id || '/' || COALESCE(m.entry_id,e.occurrence_id)) AND s.deleted=0
             WHERE c.deleted_at IS NULL AND c.id != ?2 AND c.id NOT GLOB 'system:*'
             ORDER BY e.collection_id,e.position",
        ).map_err(err)?;
        let mut rows = entries
            .query(params![KIND_ENTRY, DOWNLOADS_COLLECTION_ID])
            .map_err(err)?;
        let mut playlist = String::new();
        let mut pending = Vec::new();
        while let Some(row) = rows.next().map_err(err)? {
            let pid: String = row.get(0).map_err(err)?;
            if pid != playlist {
                Self::snapshot_playlist_entries(
                    snap,
                    &playlist,
                    &mut pending,
                    None,
                    &marks,
                    &observations,
                );
                playlist = pid;
            }
            let entry_id: String = row.get(1).map_err(err)?;
            let track_id: String = row.get(2).map_err(err)?;
            pending.push((
                entry_id,
                track_id,
                row.get::<_, Option<String>>(3).map_err(err)?,
            ));
        }
        Self::snapshot_playlist_entries(snap, &playlist, &mut pending, None, &marks, &observations);
        Ok(())
    }

    fn snapshot_playlist_entries(
        snap: &mut Snapshot,
        playlist: &str,
        pending: &mut Vec<(String, String, Option<String>)>,
        metadata: Option<&HashMap<String, Value>>,
        marks: &HashMap<(String, String), bool>,
        observations: &HashMap<String, Vec<String>>,
    ) {
        let stored: Vec<_> = pending
            .iter()
            .map(|(entry, _, position)| (position.as_deref(), entry.as_str()))
            .collect();
        let positions = assign_entry_positions(&stored);
        for ((entry_id, track_id, _), pos) in pending.drain(..).zip(positions) {
            let mut payload = json!({"trackId":track_id,"pos":pos});
            if let Some(metadata) = metadata {
                payload["track"] = metadata[&track_id].clone();
            }
            if let Some(keys) = observations.get(&track_id) {
                payload["radioObservations"] = json!(keys);
            }
            if let Some(guest) = marks.get(&(playlist.to_owned(), track_id)) {
                payload["guest"] = json!(guest);
            }
            snap.put(KIND_ENTRY, format!("{playlist}/{entry_id}"), payload);
        }
    }

    fn snapshot_notes(&self, snap: &mut Snapshot) -> Result<()> {
        snap.kinds.insert(KIND_NOTE);
        let conn = self.lock_read_connection()?;
        let mut stmt = conn
            .prepare("SELECT target_kind,target_key,target_label,body,position_seconds,created_at,updated_at FROM notes")
            .map_err(err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<f64>>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                ))
            })
            .map_err(err)?;
        for row in rows {
            let (kind, mut key, label, body, pos, created, updated) = row.map_err(err)?;
            if kind == "playlist_entry" {
                let Some((pid, occ)) = key.rsplit_once('/') else {
                    continue;
                };
                let entry: Option<String> = conn
                    .query_row(
                        "SELECT entry_id FROM sync_entry_ids WHERE playlist_id=?1 AND occurrence_id=?2",
                        params![pid, occ],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(err)?;
                key = format!("{pid}/{}", entry.unwrap_or_else(|| occ.to_owned()));
            }
            snap.put(
                KIND_NOTE,
                format!("{kind}|{key}"),
                json!({"kind":kind,"key":key,"label":label,"body":body,"positionSeconds":pos,"createdAt":created,"updatedAt":updated}),
            );
        }
        Ok(())
    }
}

// ------------------------------------------------------- adapters: write

fn read_playlist_hierarchy(
    conn: &Connection,
) -> Result<burrata_core::playlist_hierarchy::PlaylistHierarchy> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key=?1",
            [HIERARCHY_PREFERENCE],
            |row| row.get(0),
        )
        .optional()
        .map_err(err)?;
    raw.map(|value| serde_json::from_str(&value).map_err(err))
        .transpose()
        .map(Option::unwrap_or_default)
}

fn local_section_assignments(
    hierarchy: &burrata_core::playlist_hierarchy::PlaylistHierarchy,
) -> BTreeMap<(&str, &str), &str> {
    hierarchy
        .playlists
        .iter()
        .flat_map(|playlist| {
            playlist.occurrences.iter().filter_map(move |occurrence| {
                occurrence
                    .section_id
                    .as_deref()
                    .filter(|id| uuid::Uuid::parse_str(id).is_ok())
                    .map(|section| {
                        (
                            (playlist.collection_id.as_str(), occurrence.id.as_str()),
                            section,
                        )
                    })
            })
        })
        .collect()
}

fn live_section_assignment_key(
    conn: &Connection,
    playlist: &str,
    occurrence: &str,
) -> Result<Option<String>> {
    if SYSTEM_PLAYLIST_IDS.contains(&playlist)
        || playlist.starts_with("system:")
        || playlist.contains('/')
    {
        return Ok(None);
    }
    let entry: Option<String> = conn.query_row(
        "SELECT COALESCE(m.entry_id,e.occurrence_id) FROM playlist_ordered_entries e
         JOIN collections c ON c.id=e.collection_id AND c.deleted_at IS NULL
         LEFT JOIN sync_entry_ids m ON m.playlist_id=e.collection_id AND m.occurrence_id=e.occurrence_id
         WHERE e.collection_id=?1 AND e.occurrence_id=?2",
        params![playlist, occurrence],
        |row| row.get(0),
    ).optional().map_err(err)?;
    Ok(entry.map(|entry| format!("{playlist}/{entry}")))
}

impl Store {
    fn materialize_playlist_section_assignments(&self, playlist: Option<&str>) -> Result<bool> {
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        let mut assignments: HashMap<String, HashMap<String, Option<String>>> = HashMap::new();
        {
            let mut statement = tx
                .prepare(if playlist.is_some() {
                    "SELECT key,deleted,payload FROM sync_records
                 WHERE kind=?1 AND key>=?2 AND key<?3"
                } else {
                    "SELECT key,deleted,payload FROM sync_records WHERE kind=?1"
                })
                .map_err(err)?;
            let mut rows = match playlist {
                Some(id) => statement.query(params![
                    KIND_PLAYLIST_SECTION_ASSIGNMENT,
                    format!("{id}/"),
                    format!("{id}0")
                ]),
                None => statement.query([KIND_PLAYLIST_SECTION_ASSIGNMENT]),
            }
            .map_err(err)?;
            while let Some(row) = rows.next().map_err(err)? {
                let key: String = row.get(0).map_err(err)?;
                let deleted: bool = row.get(1).map_err(err)?;
                let raw: String = row.get(2).map_err(err)?;
                let Some((pid, entry)) = key.split_once('/') else {
                    continue;
                };
                let payload: Value = serde_json::from_str(&raw).map_err(err)?;
                let section = match payload.get("sectionId") {
                    _ if deleted => None,
                    Some(Value::Null) => None,
                    Some(Value::String(id)) => Some(id.clone()),
                    _ => continue,
                };
                assignments
                    .entry(pid.to_owned())
                    .or_default()
                    .insert(entry.to_owned(), section);
            }
        }
        if assignments.is_empty() {
            return Ok(false);
        }

        let mut hierarchy = read_playlist_hierarchy(&tx)?;
        let mut changed = false;
        {
            let mut entries = tx.prepare(
                "SELECT COALESCE(m.entry_id,e.occurrence_id),e.occurrence_id FROM playlist_ordered_entries e
                 JOIN collections c ON c.id=e.collection_id AND c.deleted_at IS NULL
                 LEFT JOIN sync_entry_ids m ON m.playlist_id=e.collection_id AND m.occurrence_id=e.occurrence_id
                 LEFT JOIN sync_records entry ON entry.kind='playlist_entry'
                     AND entry.key=e.collection_id || '/' || COALESCE(m.entry_id,e.occurrence_id)
                 WHERE e.collection_id=?1 AND COALESCE(entry.deleted,0)=0"
            ).map_err(err)?;
            for placement in &mut hierarchy.playlists {
                let Some(section_by_entry) = assignments.get(&placement.collection_id) else {
                    continue;
                };
                let sections: BTreeSet<_> = placement
                    .sections
                    .iter()
                    .map(|section| section.id.as_str())
                    .collect();
                let mut occurrences: HashMap<_, _> = placement
                    .occurrences
                    .iter_mut()
                    .map(|entry| (entry.id.as_str(), &mut entry.section_id))
                    .collect();
                let mut rows = entries.query([&placement.collection_id]).map_err(err)?;
                while let Some(row) = rows.next().map_err(err)? {
                    let entry: String = row.get(0).map_err(err)?;
                    let occurrence: String = row.get(1).map_err(err)?;
                    let Some(section) = section_by_entry.get(&entry) else {
                        continue;
                    };
                    // Missing layouts and entries are retried when their records arrive.
                    if section.as_deref().is_some_and(|id| !sections.contains(id)) {
                        continue;
                    }
                    if let Some(current) = occurrences.get_mut(occurrence.as_str()) {
                        if **current != *section {
                            **current = section.clone();
                            changed = true;
                        }
                    }
                }
            }
        }
        if changed {
            burrata_core::playlist_hierarchy::validate(&hierarchy)?;
            tx.execute(
                "UPDATE settings SET value=?2 WHERE key=?1",
                params![
                    HIERARCHY_PREFERENCE,
                    serde_json::to_string(&hierarchy).map_err(err)?
                ],
            )
            .map_err(err)?;
        }
        tx.commit().map_err(err)?;
        Ok(changed)
    }

    /// At rebuild, compare the relative order of surviving occurrences.
    /// A missing baseline permits additions and moves but proves no removals.
    fn collect_playlist_entries_in(
        &self,
        tx: &Transaction<'_>,
        device: &str,
        pid: &str,
        base: Option<&[(String, String, String)]>,
    ) -> Result<usize> {
        #[cfg(test)]
        PRECOLLECTIONS.with(|n| n.set(n.get() + 1));
        let readable: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM collections WHERE id=?1 AND deleted_at IS NULL)",
                [pid],
                |r| r.get(0),
            )
            .map_err(err)?;
        if !readable || SYSTEM_PLAYLIST_IDS.contains(&pid) || pid == DOWNLOADS_COLLECTION_ID {
            return Ok(0);
        }
        Self::ensure_playlist_occurrence_ids_in(tx, pid)?;
        let base_ids: HashSet<_> = base
            .unwrap_or_default()
            .iter()
            .map(|b| b.0.as_str())
            .collect();
        let mut reordered = false;
        let mut snap = Snapshot::default();
        {
            let mut stmt = tx
                .prepare(
                    "SELECT COALESCE(m.entry_id,e.occurrence_id),l.id,
                            CASE WHEN EXISTS(SELECT 1 FROM sync_moved_entries mv WHERE mv.playlist_id=e.collection_id AND mv.occurrence_id=e.occurrence_id AND mv.old_pos=json_extract(s.fp,'$.pos')) THEN NULL ELSE json_extract(s.fp,'$.pos') END,l.metadata,r.favorite,r.disposition,r.manual_metadata
                     FROM playlist_ordered_entries e
                     JOIN catalog_listings l ON l.id=e.listing_id
                     JOIN recordings r ON r.id=l.recording_id
                     LEFT JOIN sync_entry_ids m ON m.playlist_id=e.collection_id AND m.occurrence_id=e.occurrence_id
                     LEFT JOIN sync_records s ON s.kind=?1 AND s.key=(e.collection_id || '/' || COALESCE(m.entry_id,e.occurrence_id)) AND s.deleted=0
                     WHERE e.collection_id=?2
                     ORDER BY e.position",
                )
                .map_err(err)?;
            let mut rows = stmt.query(params![KIND_ENTRY, pid]).map_err(err)?;
            let mut pending = Vec::new();
            let mut metadata: HashMap<String, Value> = HashMap::new();
            while let Some(row) = rows.next().map_err(err)? {
                let track_id: String = row.get(1).map_err(err)?;
                if let std::collections::hash_map::Entry::Vacant(entry) =
                    metadata.entry(track_id.clone())
                {
                    entry.insert(self.sync_track_metadata(row, 3)?);
                }
                pending.push((
                    row.get::<_, String>(0).map_err(err)?,
                    track_id,
                    row.get::<_, Option<String>>(2).map_err(err)?,
                ));
            }
            if let Some(base) = base {
                let live: HashSet<_> = pending.iter().map(|l| l.0.as_str()).collect();
                reordered = base
                    .iter()
                    .map(|b| b.0.as_str())
                    .filter(|id| live.contains(id))
                    .ne(pending
                        .iter()
                        .map(|l| l.0.as_str())
                        .filter(|id| base_ids.contains(id)));
            }
            let marks = guest_entry_marks(tx)?;
            Self::snapshot_playlist_entries(
                &mut snap,
                pid,
                &mut pending,
                Some(&metadata),
                &marks,
                &radio_observations(tx)?,
            );
        }
        let prefix = format!("{pid}/");
        let end = format!("{pid}0");
        let existing: BTreeMap<String, (String, bool)> = {
            let mut stmt = tx
                .prepare_cached(
                    "SELECT key,fp,deleted FROM sync_records WHERE kind=?1 AND key>=?2 AND key<?3",
                )
                .map_err(err)?;
            let rows = stmt
                .query_map(params![KIND_ENTRY, &prefix, &end], |r| {
                    Ok((r.get(0)?, (r.get(1)?, r.get::<_, i64>(2)? != 0)))
                })
                .map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        let mut changed = 0;
        for ((_, key), payload) in &snap.records {
            let id = key.strip_prefix(&prefix).unwrap_or(key);
            if base.is_some()
                && ((!reordered && base_ids.contains(id))
                    || existing.get(key).is_some_and(|(_, dead)| *dead)
                    || meta_get(tx, &format!("unmat:{KIND_ENTRY}|{key}"))?.is_some())
            {
                continue;
            }
            let fp = fingerprint(KIND_ENTRY, payload);
            if existing
                .get(key)
                .is_some_and(|(old, dead)| !dead && *old == fp)
            {
                continue;
            }
            let hlc = Self::next_hlc(tx, device)?;
            write_record(tx, KIND_ENTRY, key, &hlc, device, false, &fp, payload)?;
            changed += 1;
        }
        for (key, (_, dead)) in &existing {
            let id = key.strip_prefix(&prefix).unwrap_or(key);
            if *dead
                || snap
                    .records
                    .contains_key(&(KIND_ENTRY.to_owned(), key.clone()))
                || (base.is_some() && !base_ids.contains(id))
                || meta_get(tx, &format!("unmat:{KIND_ENTRY}|{key}"))?.is_some()
            {
                continue;
            }
            let last: Value = tx
                .query_row(
                    "SELECT payload FROM sync_records WHERE kind=?1 AND key=?2",
                    params![KIND_ENTRY, key],
                    |r| r.get::<_, String>(0),
                )
                .ok()
                .and_then(|p| serde_json::from_str(&p).ok())
                .unwrap_or(Value::Null);
            let hlc = Self::next_hlc(tx, device)?;
            write_record(tx, KIND_ENTRY, key, &hlc, device, true, "", &last)?;
            changed += 1;
        }
        Ok(changed)
    }

    /// Surviving occurrences retain their IDs and their current local notes.
    /// Only unresolved notes and newly mapped occurrences need replay.
    fn replay_entry_notes(&self, pid: &str) -> Result<()> {
        let keys = {
            let conn = self.lock_connection()?;
            let mut stmt=conn.prepare("SELECT key FROM sync_records
                WHERE kind=?1 AND key>=?2 AND key<?3
                AND EXISTS(SELECT 1 FROM sync_meta m WHERE m.key='unmat:'||?1||'|'||sync_records.key)").map_err(err)?;
            let rows = stmt
                .query_map(
                    params![
                        KIND_NOTE,
                        format!("playlist_entry|{pid}/"),
                        format!("playlist_entry|{pid}0")
                    ],
                    |r| Ok((KIND_NOTE.to_owned(), r.get::<_, String>(0)?)),
                )
                .map_err(err)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()
                .map_err(err)?
        };
        if !keys.is_empty() {
            self.sync_materialize(&keys)?;
        }
        Ok(())
    }

    fn sync_materialize(&self, touched: &[(String, String)]) -> Result<bool> {
        let records = {
            let conn = self.lock_connection()?;
            let mut out: Vec<(String, String, bool, Value)> = Vec::new();
            // Entry keys locate their playlists. Rebuilding each playlist
            // reads its live payloads and preserves unmaterializable entries.
            let mut record = conn
                .prepare_cached(
                    "SELECT deleted,CASE WHEN kind=?3 THEN NULL ELSE payload END
                     FROM sync_records WHERE kind=?1 AND key=?2",
                )
                .map_err(err)?;
            for (kind, key) in touched {
                let row: Option<(i64, Option<String>)> = record
                    .query_row(params![kind, key, KIND_ENTRY], |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })
                    .optional()
                    .map_err(err)?;
                if let Some((dead, payload)) = row {
                    let payload = payload
                        .as_deref()
                        .and_then(|text| serde_json::from_str(text).ok())
                        .unwrap_or(Value::Null);
                    out.push((kind.clone(), key.clone(), dead != 0, payload));
                }
            }
            out
        };
        let of = |kind: &str| {
            records
                .iter()
                .filter(move |r| r.0 == kind)
                .collect::<Vec<_>>()
        };
        // One record that cannot be written must not stop the others, and
        // must not later look like a local deletion (see `sync_collect`).
        let note = |kind: &str, key: &str, ok: bool| {
            let name = format!("unmat:{kind}|{key}");
            let _ = if ok {
                self.lock_connection().and_then(|c| {
                    c.execute("DELETE FROM sync_meta WHERE key=?1", [&name])
                        .map(|_| ())
                        .map_err(err)
                })
            } else {
                self.sync_set_meta(&name, "1")
            };
        };
        let mut organization_changed = false;
        for (_, key, dead, payload) in of(KIND_SETTING) {
            if key == FAVORITES_KEY {
                continue;
            }
            note(
                KIND_SETTING,
                key,
                self.apply_setting(key, *dead, payload).is_ok(),
            );
        }
        for (_, key, _, _) in of(KIND_BOOKMARK) {
            self.apply_bookmark(key)?;
        }
        for chunk in of(KIND_SAVED_TRACK).chunks(APPLY_CHUNK) {
            let tracks = chunk
                .iter()
                .map(|row| {
                    if row.2 {
                        return None;
                    }
                    saved_track_payload(&row.3).filter(|track| track.id == row.1)
                })
                .collect::<Option<Vec<_>>>();
            let saved = tracks.is_some_and(|tracks| {
                // Batch saves deduplicate by ID. In an irregular chunk keep
                // the original per-row operation order and marker outcomes.
                let mut ids = std::collections::HashSet::with_capacity(tracks.len());
                tracks.iter().all(|track| ids.insert(track.id.as_str()))
                    && self.save_library_tracks(&tracks).is_ok()
            });
            for (_, key, dead, payload) in chunk {
                note(
                    KIND_SAVED_TRACK,
                    key,
                    saved || self.apply_saved_track(key, *dead, payload).is_ok(),
                );
            }
        }
        for (_, key, dead, payload) in of(KIND_PLAYBACK_SOURCE) {
            note(
                KIND_PLAYBACK_SOURCE,
                key,
                self.apply_playback_source(key, *dead, payload).is_ok(),
            );
        }
        let domains: Vec<Arc<dyn SyncDomain>> = self.sync_domains.lock().map_err(err)?.clone();
        for domain in domains {
            for (_, key, dead, payload) in of(domain.kind()) {
                note(
                    domain.kind(),
                    key,
                    domain.apply(key, *dead, payload).is_ok(),
                );
            }
        }
        for (_, key, dead, payload) in of(KIND_PASTED_LYRICS) {
            let pref = format!("lyrics.choice.v1.{key}");
            let applied = if *dead {
                self.clear_json_preference_if_field_matches(&pref, "provider", "pasted")
                    .map(|_| ())
            } else {
                self.set_json_preference(&pref, &json!({"provider":"pasted","text":payload}))
            };
            note(KIND_PASTED_LYRICS, key, applied.is_ok());
        }
        for (_, key, dead, payload) in of(KIND_RADIO) {
            note(
                KIND_RADIO,
                key,
                self.apply_radio(key, *dead, payload).is_ok(),
            );
        }
        for (_, key, dead, payload) in of(KIND_SIDEBAR) {
            let applied = self.apply_sidebar_layout(key, *dead, payload);
            organization_changed |= matches!(applied, Ok(true));
            note(KIND_SIDEBAR, key, applied.is_ok());
        }
        for (_, key, dead, payload) in of(KIND_SAVED_ENTITY) {
            note(
                KIND_SAVED_ENTITY,
                key,
                self.apply_saved_entity(key, *dead, payload).is_ok(),
            );
        }
        for (_, key, dead, payload) in of(KIND_PLAYLIST) {
            note(
                KIND_PLAYLIST,
                key,
                self.apply_playlist(key, *dead, payload).is_ok(),
            );
        }
        let mut playlists: BTreeSet<String> = BTreeSet::new();
        for (_, key, _, _) in of(KIND_ENTRY) {
            if let Some((pid, _)) = key.split_once('/') {
                playlists.insert(pid.to_owned());
            }
        }
        for pid in &playlists {
            if !self.postponed(pid) && self.rebuild_playlist_entries(pid).is_err() {
                self.sync_set_meta(&format!("unmat:entries|{pid}"), "1")?;
            }
        }
        for (_, key, dead, payload) in of(KIND_PLAYLIST_ORGANIZATION) {
            let applied = self.apply_playlist_organization(*dead, payload);
            organization_changed |= matches!(applied, Ok(true));
            note(KIND_PLAYLIST_ORGANIZATION, key, applied.is_ok());
        }
        let mut assignment_playlists = playlists.clone();
        assignment_playlists.extend(of(KIND_PLAYLIST).iter().map(|(_, key, _, _)| key.clone()));
        for (_, key, _, _) in of(KIND_PLAYLIST_SECTION_ASSIGNMENT) {
            if let Some((playlist, _)) = key.rsplit_once('/') {
                assignment_playlists.insert(playlist.to_owned());
            }
        }
        if of(KIND_PLAYLIST_ORGANIZATION).is_empty() {
            for pid in &assignment_playlists {
                let applied = self.materialize_playlist_section_assignments(Some(pid));
                organization_changed |= matches!(applied, Ok(true));
                note("section-assignments", pid, applied.is_ok());
            }
        } else {
            let applied = self.materialize_playlist_section_assignments(None);
            organization_changed |= matches!(applied, Ok(true));
            note("section-assignments-all", SIDEBAR_KEY, applied.is_ok());
        }
        if of(KIND_SETTING)
            .iter()
            .any(|(_, key, _, _)| key == FAVORITES_KEY)
            || !of(KIND_PLAYLIST).is_empty()
            || !playlists.is_empty()
        {
            note(
                KIND_SETTING,
                FAVORITES_KEY,
                self.sync_reconcile_favorites().is_ok(),
            );
        }
        for (_, key, _, _) in of(KIND_NOTE) {
            self.apply_note(key)?;
        }
        for pid in &playlists {
            self.replay_entry_notes(pid)?;
        }
        // Last: a playlist, favorite or setting applied above may have released a track.
        self.retry_held_removals()?;
        Ok(organization_changed)
    }

    /// The id of this device's Favorites playlist when it exists, is active and has tracks.
    fn favorites_playlist_with_tracks(&self) -> Result<Option<String>> {
        let Some(prefs) = self.get_json_preference("playlistPreferences.v1")? else {
            return Ok(None);
        };
        let Some(id) = prefs["favoritesPlaylistId"]
            .as_str()
            .filter(|i| !i.is_empty())
        else {
            return Ok(None);
        };
        let conn = self.lock_read_connection()?;
        let tracks: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM collections c WHERE c.id=?1 AND c.deleted_at IS NULL AND (EXISTS(SELECT 1 FROM collection_members m WHERE m.collection_id=c.id) OR EXISTS(SELECT 1 FROM playlist_ordered_entries e WHERE e.collection_id=c.id))",
                [id],
                |r| r.get(0),
            )
            .map_err(err)?;
        Ok((tracks > 0).then(|| id.to_owned()))
    }

    /// Save a user's explicit selection with its group record in one transaction.
    pub fn sync_select_favorites(&self, prefs: &Value) -> Result<()> {
        let id = prefs[FAVORITES_KEY]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or("Choose a playlist for Liked Songs")?;
        let choice = json!({"id": id, "explicit": true});
        let mut conn = self.lock_connection()?;
        let device = sync_device_id_in(&conn)?;
        let tx = conn.transaction().map_err(err)?;
        let hlc = Self::next_hlc(&tx, &device)?;
        write_record(
            &tx,
            KIND_SETTING,
            FAVORITES_KEY,
            &hlc,
            &device,
            false,
            &fingerprint(KIND_SETTING, &choice),
            &choice,
        )?;
        tx.execute("INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value WHERE settings.value != excluded.value", params![FAVORITES_PREFERENCE, prefs.to_string()]).map_err(err)?;
        tx.commit().map_err(err)
    }

    /// The last-writer-wins preference chooses the group target. Before adopting
    /// it, copy live likes from the independent local target once. The source
    /// playlist stays intact, including its order and occurrence metadata.
    pub fn sync_reconcile_favorites(&self) -> Result<()> {
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        let raw: Option<String> = tx
            .query_row(
                "SELECT payload FROM sync_records WHERE kind=?1 AND key=?2 AND deleted=0",
                params![KIND_SETTING, FAVORITES_KEY],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
        let Some(raw) = raw else { return Ok(()) };
        let choice: Value = serde_json::from_str(&raw).map_err(err)?;
        let Some(id) = choice
            .as_str()
            .or_else(|| choice["id"].as_str())
            .filter(|id| !id.is_empty())
        else {
            return Ok(());
        };
        let explicit = choice["explicit"].as_bool() == Some(true);
        let raw: Option<String> = tx
            .query_row(
                "SELECT value FROM settings WHERE key=?1",
                [FAVORITES_PREFERENCE],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
        let prefs: Value = raw
            .map(|raw| serde_json::from_str(&raw))
            .transpose()
            .map_err(err)?
            .unwrap_or(Value::Null);
        let current = prefs[FAVORITES_KEY].as_str().unwrap_or_default();
        let active: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM collections WHERE id=?1 AND deleted_at IS NULL)",
                [id],
                |r| r.get(0),
            )
            .map_err(err)?;
        if !active || meta_get(&tx, &format!("unmat:entries|{id}"))?.is_some() {
            return Err("the group's Liked Songs playlist has not arrived yet".into());
        }
        if current == id {
            // Older builds synchronized membership without updating the heart cache.
            Self::sync_favorite_flags(&tx, id)?;
            return tx.commit().map_err(err);
        }
        if !explicit && !current.is_empty() {
            Self::merge_favorite_entries(&tx, current, id)?;
            // Only the old empty default is set aside. Nonempty lists, including
            // their metadata and order, remain available as ordinary playlists.
            tx.execute("UPDATE collections SET deleted_at=?2 WHERE id=?1 AND deleted_at IS NULL AND NOT EXISTS(SELECT 1 FROM collection_members WHERE collection_id=?1) AND NOT EXISTS(SELECT 1 FROM playlist_ordered_entries WHERE collection_id=?1)", params![current, chrono::Utc::now().to_rfc3339()]).map_err(err)?;
        }
        tx.execute("INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=json_set(settings.value,'$.favoritesPlaylistId',?3)", params![FAVORITES_PREFERENCE, json!({"favoritesPlaylistId": id}).to_string(), id]).map_err(err)?;
        Self::sync_favorite_flags(&tx, id)?;
        tx.commit().map_err(err)
    }

    /// Hearts are a projection of the selected playlist's live membership, not
    /// the embedded track snapshots (which can predate a later explicit unlike).
    /// Work at recording identity so linked provider listings share the same flag.
    fn sync_favorite_flags(tx: &Transaction<'_>, id: &str) -> Result<()> {
        use sha2::{Digest, Sha256};
        // A missing versioned marker repairs older installations once. Thereafter
        // compare only indexed member IDs; unchanged exchanges do not run UPDATEs.
        // Read live membership so local edits are detected even before collection.
        let mut digest = Sha256::new();
        digest.update((id.len() as u64).to_le_bytes());
        digest.update(id.as_bytes());
        {
            let mut stmt = tx.prepare(
                "SELECT recording_id FROM collection_members WHERE collection_id=?1 ORDER BY recording_id",
            ).map_err(err)?;
            let rows = stmt
                .query_map([id], |row| row.get::<_, String>(0))
                .map_err(err)?;
            for row in rows {
                let recording = row.map_err(err)?;
                digest.update((recording.len() as u64).to_le_bytes());
                digest.update(recording.as_bytes());
            }
        }
        let signature = format!("{:x}", digest.finalize());
        if meta_get(tx, "favorites-hearts-v1")?.as_deref() == Some(signature.as_str()) {
            return Ok(());
        }
        // Restrict reads to current hearts and target members, not the whole catalog.
        tx.execute(
            "UPDATE recordings SET favorite=0 WHERE favorite=1 AND NOT EXISTS(
                 SELECT 1 FROM collection_members m WHERE m.collection_id=?1 AND m.recording_id=recordings.id)",
            [id],
        ).map_err(err)?;
        tx.execute(
            "UPDATE recordings SET favorite=1 WHERE favorite=0 AND id IN(
                 SELECT recording_id FROM collection_members WHERE collection_id=?1)",
            [id],
        )
        .map_err(err)?;
        meta_set(tx, "favorites-hearts-v1", &signature)?;
        // Retire the older service-layer hydration request in the same transaction.
        tx.execute("DELETE FROM sync_meta WHERE key='favorites-adopted'", [])
            .map_err(err)?;
        Ok(())
    }

    fn merge_favorite_entries(tx: &Transaction<'_>, source: &str, target: &str) -> Result<()> {
        use sha2::{Digest, Sha256};
        let source_rows = ordered_occurrence_rows(tx, source)?;
        if source_rows.is_empty() {
            let legacy_members: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM collection_members WHERE collection_id=?1)",
                    [source],
                    |r| r.get(0),
                )
                .map_err(err)?;
            return if legacy_members {
                Err("local Liked Songs have not been collected yet".into())
            } else {
                Ok(())
            };
        }
        let mut stmt = tx.prepare(
            "SELECT deleted, payload FROM sync_records WHERE kind=?1 AND substr(key,1,length(?2))=?2",
        ).map_err(err)?;
        let source_prefix = format!("{source}/");
        let rows = stmt
            .query_map(params![KIND_ENTRY, source_prefix], |r| {
                Ok((r.get::<_, bool>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(err)?;
        let mut source_records = BTreeMap::new();
        for row in rows {
            let (deleted, body) = row.map_err(err)?;
            let payload: Value = serde_json::from_str(&body).map_err(err)?;
            if !deleted {
                if let Some(id) = payload["trackId"].as_str() {
                    source_records.insert(id.to_owned(), payload);
                }
            }
        }
        // Use the live source order and wait for a subsequent collect if a
        // concurrent edit introduced a song we do not have a record for yet.
        if source_rows
            .iter()
            .any(|row| !source_records.contains_key(&row.listing_id))
        {
            return Err("local Liked Songs have not been collected yet".into());
        }
        let mut seen: BTreeSet<String> = ordered_occurrence_rows(tx, target)?
            .into_iter()
            .map(|row| row.listing_id)
            .collect();
        let target_prefix = format!("{target}/");
        let rows = stmt
            .query_map(params![KIND_ENTRY, target_prefix], |r| {
                Ok((r.get::<_, bool>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(err)?;
        let mut pos: Option<String> = None;
        let mut received_entries = false;
        for row in rows {
            received_entries = true;
            let (deleted, body) = row.map_err(err)?;
            let payload: Value = serde_json::from_str(&body).map_err(err)?;
            // Existing entries and tombstones both take precedence over migration.
            if let Some(id) = payload["trackId"].as_str() {
                seen.insert(id.to_owned());
            }
            if !deleted {
                if let Some(next) = payload["pos"]
                    .as_str()
                    .filter(|next| pos.as_deref().is_none_or(|last| *next > last))
                {
                    pos = Some(next.to_owned());
                }
            }
        }
        // A legacy selection was originally advertised only after it had a
        // track. Wait for an entry or tombstone before appending into it.
        if !received_entries {
            return Err("the group's Liked Songs entries have not arrived yet".into());
        }
        let mut added = false;
        let device = sync_device_id_in(tx)?;
        for row in source_rows {
            if !seen.insert(row.listing_id.clone()) {
                continue;
            }
            let entry_id = format!("favorite-{:x}", Sha256::digest(row.listing_id.as_bytes()));
            let inserted = tx.execute("INSERT OR IGNORE INTO collection_members(collection_id,recording_id,position) SELECT ?1,recording_id,(SELECT COALESCE(MAX(position),0)+1 FROM collection_members WHERE collection_id=?1) FROM catalog_listings WHERE id=?2", params![target, row.listing_id]).map_err(err)?;
            if inserted == 0 {
                continue;
            }
            tx.execute(
                "INSERT OR IGNORE INTO playlist_ordered_collections(collection_id) VALUES(?1)",
                [target],
            )
            .map_err(err)?;
            let occurrence_id = uuid::Uuid::new_v4().to_string();
            tx.execute("INSERT INTO playlist_ordered_entries(collection_id,position,listing_id,occurrence_id) VALUES(?1,(SELECT COALESCE(MAX(position),-1)+1 FROM playlist_ordered_entries WHERE collection_id=?1),?2,?3)", params![target, row.listing_id, occurrence_id]).map_err(err)?;
            tx.execute(
                "INSERT INTO sync_entry_ids(playlist_id,occurrence_id,entry_id) VALUES(?1,?2,?3)",
                params![target, occurrence_id, entry_id],
            )
            .map_err(err)?;
            let mut payload = source_records
                .remove(&row.listing_id)
                .expect("live source was checked");
            let next = position_between(pos.as_deref(), None);
            payload["pos"] = json!(next);
            pos = Some(next);
            let hlc = Self::next_hlc(tx, &device)?;
            let fp = fingerprint(KIND_ENTRY, &payload);
            write_record(
                tx,
                KIND_ENTRY,
                &format!("{target}/{entry_id}"),
                &hlc,
                &device,
                false,
                &fp,
                &payload,
            )?;
            added = true;
        }
        if added {
            sync_hierarchy_occurrences(tx, target, &ordered_occurrence_rows(tx, target)?)?;
        }
        Ok(())
    }

    fn apply_setting(&self, key: &str, dead: bool, payload: &Value) -> Result<()> {
        if dead || !SYNCED_SETTING_KEYS.contains(&key) {
            return Ok(());
        }
        let mut value = serde_json::to_value(self.settings()?).map_err(err)?;
        if let Some(map) = value.as_object_mut() {
            if map.get(key) == Some(payload) {
                return Ok(());
            }
            map.insert(key.to_owned(), payload.clone());
        }
        let settings = Settings::from_persisted_value(value)?;
        self.save_settings(&settings)
    }

    fn bookmark_payload(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, Value)> {
        Ok((
            r.get::<_, String>(0)?,
            json!({
                "recordingId": r.get::<_, Option<String>>(1)?,
                "sourceKey": r.get::<_, String>(2)?,
                "track": serde_json::from_str::<Value>(&r.get::<_, String>(3)?).unwrap_or(Value::Null),
                "positionSeconds": r.get::<_, f64>(4)?,
                "name": r.get::<_, String>(5)?,
                "note": r.get::<_, String>(6)?,
                "createdAt": r.get::<_, Option<String>>(7)?,
                "updatedAt": r.get::<_, Option<String>>(8)?,
            }),
        ))
    }

    fn live_bookmark(conn: &Connection, id: &str) -> Result<Option<Value>> {
        conn.query_row("SELECT id,recording_id,source_key,track_snapshot,position_seconds,name,note,created_at,updated_at FROM track_bookmarks WHERE id=?1",[id],Self::bookmark_payload).optional().map(|row|row.map(|(_,p)|p)).map_err(err)
    }

    fn bookmark_revision(conn: &Connection, id: &str) -> Result<Option<String>> {
        conn.query_row(
            "SELECT json_array(updated_at,name,note) FROM track_bookmarks WHERE id=?1",
            [id],
            |r| r.get(0),
        )
        .optional()
        .map_err(err)
    }

    fn apply_bookmark(&self, id: &str) -> Result<()> {
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        let marker = format!("unmat:{KIND_BOOKMARK}|{id}");
        let Some(base) = meta_get(&tx, &marker)? else {
            return Ok(());
        };
        let (dead, raw, previous, origin): (bool, String, String, String) = tx
            .query_row(
                "SELECT deleted,payload,hlc,origin FROM sync_records WHERE kind=?1 AND key=?2",
                params![KIND_BOOKMARK, id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .map_err(err)?;
        let p: Value = serde_json::from_str(&raw).map_err(err)?;
        Self::archive_versions(&tx, KIND_BOOKMARK, id, &p)?;
        let revision = Self::bookmark_revision(&tx, id)?;
        if revision.is_none() && base.starts_with('[') && !dead {
            let device = sync_device_id_in(&tx)?;
            let hlc = Self::next_hlc(&tx, &device)?;
            extend_lineage(&tx, KIND_BOOKMARK, id, &previous)?;
            write_record(&tx, KIND_BOOKMARK, id, &hlc, &device, true, "", &p)?;
        } else if revision.is_some_and(|rev| rev != base) {
            let mut local = Self::live_bookmark(&tx, id)?.ok_or("Missing live bookmark")?;
            if !dead {
                if let Some(text) = loser_text(KIND_BOOKMARK, &p, &local) {
                    let name = device_name_in(&tx, &origin)?;
                    if Self::append_conflict_text(&tx, KIND_BOOKMARK, id, &mut local, &text, &name)?
                    {
                        Self::write_bookmark(&tx, id, false, &local)?;
                    }
                }
            }
            let device = sync_device_id_in(&tx)?;
            let hlc = Self::next_hlc(&tx, &device)?;
            extend_lineage(&tx, KIND_BOOKMARK, id, &previous)?;
            write_record(
                &tx,
                KIND_BOOKMARK,
                id,
                &hlc,
                &device,
                false,
                &fingerprint(KIND_BOOKMARK, &local),
                &local,
            )?;
        } else {
            Self::write_bookmark(&tx, id, dead, &p)?;
        }
        tx.execute("DELETE FROM sync_meta WHERE key=?1", [marker])
            .map_err(err)?;
        tx.commit().map_err(err)
    }

    fn write_bookmark(conn: &Connection, id: &str, dead: bool, p: &Value) -> Result<()> {
        if dead {
            conn.execute("DELETE FROM track_bookmarks WHERE id=?1", [id])
                .map_err(err)?;
            return Ok(());
        }
        conn.execute(
            "INSERT INTO track_bookmarks(id,recording_id,source_key,track_snapshot,position_seconds,name,note,created_at,updated_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)
             ON CONFLICT(id) DO UPDATE SET recording_id=?2,source_key=?3,track_snapshot=?4,position_seconds=?5,name=?6,note=?7,created_at=?8,updated_at=?9",
            params![
                id,
                p["recordingId"].as_str(),
                p["sourceKey"].as_str().unwrap_or_default(),
                p["track"].to_string(),
                p["positionSeconds"].as_f64().unwrap_or(0.0),
                p["name"].as_str().unwrap_or_default(),
                p["note"].as_str().unwrap_or_default(),
                p["createdAt"].as_str(),
                p["updatedAt"].as_str(),
            ],
        )
        .map_err(err)?;
        Ok(())
    }

    /// Register a record kind owned by a higher layer (play history).
    /// Device records that fail this check are refused and not counted.
    pub fn set_sync_verifier(&self, verifier: RecordVerifier) {
        if let Ok(mut slot) = self.sync_verifier.lock() {
            *slot = Some(verifier);
        }
    }

    /// Drop unconfirmed device records older than `max_age_ms` (a relay's junk).
    pub fn sync_expire_unconfirmed(&self, max_age_ms: i64) -> Result<usize> {
        let conn = self.lock_connection()?;
        let me = sync_device_id_in(&conn)?;
        let cutoff = chrono::Utc::now().timestamp_millis() - max_age_ms;
        let mut stmt = conn
            .prepare("SELECT kind,key,hlc FROM sync_records WHERE kind IN (?1,?2) AND deleted=0")
            .map_err(err)?;
        let rows: Vec<(String, String, String)> = stmt
            .query_map(params![KIND_DEVICE, KIND_REMOVAL], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(err)?
            .collect::<std::result::Result<_, _>>()
            .map_err(err)?;
        drop(stmt);
        let mut dropped = 0;
        for (kind, key, hlc) in rows {
            let old = parse_hlc(&hlc).is_some_and(|(wall, _, _)| wall < cutoff);
            if old && !record_protected(&conn, &me, &kind, &key)? {
                conn.execute(
                    "DELETE FROM sync_records WHERE kind=?1 AND key=?2",
                    params![kind, key],
                )
                .map_err(err)?;
                dropped += 1;
            }
        }
        Ok(dropped)
    }

    pub fn register_sync_domain(&self, domain: Arc<dyn SyncDomain>) -> Result<()> {
        let mut domains = self.sync_domains.lock().map_err(err)?;
        domains.retain(|d| d.kind() != domain.kind());
        domains.push(domain);
        *self.sync_history_clean.lock().map_err(err)? = None;
        Ok(())
    }

    fn apply_saved_track(&self, id: &str, dead: bool, p: &Value) -> Result<()> {
        if !dead {
            if let Some(track) = saved_track_payload(p) {
                self.save_library_tracks(&[track])?;
            }
            return Ok(());
        }
        // A replacement is an annotation, never a remote instruction to
        // merge identities. Do not remove the only available copy when the
        // replacement is unknown here or resolves back to this track.
        let conn = self.lock_connection()?;
        if let Some(target) = p["replacedBy"].as_str() {
            if !replacement_settled(&conn, id, target)? {
                return Ok(());
            }
        }
        unsave_unused_track(&conn, id)
    }

    /// Removals held back because something here still used the track, or a replaced
    /// track's replacement was not here yet: look again.
    fn retry_held_removals(&self) -> Result<()> {
        let conn = self.lock_connection()?;
        // A compacted tombstone no longer says whether it was a replacement: keep.
        let kept: Vec<(String, Option<String>)> = conn
            .prepare_cached(
                "SELECT p.key,CASE WHEN json_type(r.payload,'$.replacedBy')='text' THEN json_extract(r.payload,'$.replacedBy') END
                 FROM sync_projection p
                 JOIN sync_records r ON r.kind=p.kind AND r.key=p.key
                 WHERE p.kind='saved_track' AND p.fp<>'' AND r.deleted=1 AND r.fp<>'compacted'",
            )
            .map_err(err)?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(err)?
            .collect::<rusqlite::Result<_>>()
            .map_err(err)?;
        for (id, target) in kept {
            if let Some(target) = target {
                if !replacement_settled(&conn, &id, &target)? {
                    continue;
                }
            }
            unsave_unused_track(&conn, &id)?;
        }
        Ok(())
    }

    /// The confirmed source matches of saved provider tracks, by `recording|fingerprint|provider`.
    /// Only the identifiers and the match evidence travel: no secrets and no file paths.
    fn playback_source_records(&self) -> Result<Vec<(String, Value)>> {
        let now = chrono::Utc::now().to_rfc3339();
        let conn = self.lock_read_connection()?;
        let has_sources: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM verified_playback_sources)",
                [],
                |row| row.get(0),
            )
            .map_err(err)?;
        if !has_sources {
            return Ok(Vec::new());
        }
        // The first 1024 library index entries give a lower bound on saved provider tracks.
        // The provider check needs one row lookup per canonical entry in that bounded slice.
        let saved_count: i64 = conn
            .query_row(
                "SELECT count(*) FROM (
                    SELECT id,recording_id
                    FROM catalog_listings INDEXED BY catalog_listings_library_cover
                    WHERE in_library=1 LIMIT 1024
                 ) AS saved
                 WHERE saved.id=saved.recording_id
                 AND (SELECT provider FROM catalog_listings WHERE id=saved.id)!='local'",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);
        // Count expired sources too, since scanning source-first can visit them. If the count
        // reaches the limit or a probe fails, keep the original library-first join.
        let source_first = saved_count > 0
            && conn
                .query_row(
                    "SELECT count(*) FROM (SELECT 1 FROM verified_playback_sources LIMIT ?1)",
                    [saved_count],
                    |row| row.get::<_, i64>(0),
                )
                .is_ok_and(|source_count| source_count < saved_count);
        let sql = if source_first {
            "SELECT v.recording_id,v.fingerprint,v.provider,v.provider_id,v.permanent_url,
                    v.expires_at,v.updated_at,v.verification_proof
             FROM verified_playback_sources v
             WHERE v.expires_at>?1 AND EXISTS (
                 SELECT 1 FROM catalog_listings l
                 WHERE l.id=v.recording_id AND l.id=l.recording_id
                 AND l.in_library=1 AND l.provider!='local'
             )
             ORDER BY v.recording_id,v.fingerprint,v.provider"
        } else {
            "SELECT v.recording_id,v.fingerprint,v.provider,v.provider_id,v.permanent_url,
                    v.expires_at,v.updated_at,v.verification_proof
             FROM verified_playback_sources v
             JOIN catalog_listings l ON l.id=v.recording_id AND l.id=l.recording_id
             WHERE l.in_library=1 AND l.provider!='local' AND v.expires_at>?1
             ORDER BY v.recording_id,v.fingerprint,v.provider"
        };
        let mut stmt = conn.prepare(sql).map_err(err)?;
        let rows = stmt
            .query_map([&now], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, Option<String>>(7)?,
                ))
            })
            .map_err(err)?;
        let mut out = Vec::new();
        for row in rows {
            let (recording, fingerprint, provider, provider_id, url, expires, updated, proof) =
                row.map_err(err)?;
            let proof = proof
                .and_then(|text| decode::<Value>(text).ok())
                .and_then(sanitized_source_proof);
            out.push((
                format!("{recording}|{fingerprint}|{provider}"),
                json!({"providerId":provider_id,"permanentUrl":url,"expiresAt":expires,
                       "updatedAt":updated,"proof":proof}),
            ));
        }
        Ok(out)
    }

    fn apply_playback_source(&self, key: &str, dead: bool, p: &Value) -> Result<()> {
        let mut parts = key.rsplitn(3, '|');
        let (Some(provider), Some(fingerprint), Some(recording)) =
            (parts.next(), parts.next(), parts.next())
        else {
            return Ok(());
        };
        let mut connection = self.lock_connection()?;
        if dead {
            connection
                .execute(
                    "DELETE FROM verified_playback_sources WHERE recording_id=?1 AND fingerprint=?2 AND provider=?3",
                    params![recording, fingerprint, provider],
                )
                .map_err(err)?;
            return Ok(());
        }
        let (Some(provider_id), Some(url), Some(expires)) = (
            p["providerId"].as_str(),
            p["permanentUrl"].as_str(),
            p["expiresAt"].as_str(),
        ) else {
            return Ok(());
        };
        // The same checks as saving a source here: an invalid or expired match is ignored.
        let live =
            chrono::DateTime::parse_from_rfc3339(expires).is_ok_and(|at| at > chrono::Utc::now());
        if fingerprint.len() != 64
            || !fingerprint.bytes().all(|byte| byte.is_ascii_hexdigit())
            || !matches!(provider, "youtube" | "soundcloud")
            || !stable_provider_id(provider, provider_id)
            || url.len() > 2048
            || !stable_playback_source_matches(provider, provider_id, url)
            || !live
        {
            return Ok(());
        }
        // Whether the listing is its own recording, and whether this device
        // offers its sources (the same condition as `playback_source_records`).
        let listing: Option<(bool, bool)> = connection
            .query_row(
                "SELECT id=recording_id,in_library=1 AND provider<>'local' FROM catalog_listings WHERE id=?1",
                [recording],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(err)?;
        match listing.map(|(canonical, _)| canonical) {
            Some(true) => {}
            // This listing resolves to another recording on this device. A
            // verified source for the old identity must never follow that link.
            Some(false) => {
                // A relinked recording cannot use the source. Absence here
                // must not delete a peer's valid match.
                connection
                    .execute(
                        "INSERT OR REPLACE INTO sync_projection(kind,key,fp) VALUES(?1,?2,'')",
                        params![KIND_PLAYBACK_SOURCE, key],
                    )
                    .map_err(err)?;
                return Ok(());
            }
            // The listing has not arrived yet; retain the source for a later exchange.
            None => return Err("the track of this source match is not here yet".into()),
        }
        let updated = p["updatedAt"]
            .as_str()
            .filter(|text| chrono::DateTime::parse_from_rfc3339(text).is_ok())
            .map(str::to_owned)
            .unwrap_or_else(|| chrono::Utc::now().to_rfc3339());
        let proof = sanitized_source_proof(p["proof"].clone())
            .map(|proof| encode(&proof))
            .transpose()?;
        let transaction = connection.transaction().map_err(err)?;
        transaction
            .execute(
                "INSERT INTO verified_playback_sources(recording_id,fingerprint,provider,provider_id,permanent_url,expires_at,updated_at,verification_proof)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
                 ON CONFLICT(recording_id,fingerprint,provider) DO UPDATE SET
                     provider_id=excluded.provider_id,permanent_url=excluded.permanent_url,
                     expires_at=excluded.expires_at,updated_at=excluded.updated_at,
                     verification_proof=excluded.verification_proof",
                params![recording, fingerprint.to_ascii_lowercase(), provider, provider_id, url, expires, updated, proof],
            )
            .map_err(err)?;
        if listing.is_some_and(|(_, offered)| !offered) {
            // Usable here, but not offered from here: its absence from the next
            // collection must not delete the peer's match.
            transaction
                .execute(
                    "INSERT OR REPLACE INTO sync_projection(kind,key,fp) VALUES(?1,?2,'')",
                    params![KIND_PLAYBACK_SOURCE, key],
                )
                .map_err(err)?;
        }
        transaction.commit().map_err(err)
    }

    fn apply_radio(&self, id: &str, dead: bool, p: &Value) -> Result<()> {
        let mut items = match self.get_json_preference("radioStations.v1")? {
            Some(Value::Array(items)) => items,
            _ => Vec::new(),
        };
        let position = items.iter().position(|i| i["id"].as_str() == Some(id));
        match (position, dead) {
            (Some(i), true) => {
                items.remove(i);
            }
            (Some(i), false) => items[i] = p.clone(),
            (None, false) => items.push(p.clone()),
            (None, true) => return Ok(()),
        }
        self.set_json_preference("radioStations.v1", &Value::Array(items))
    }

    /// A removed layout never wipes this device's sections: it only matters that a peer has one.
    fn apply_sidebar_layout(&self, key: &str, dead: bool, p: &Value) -> Result<bool> {
        if dead || key != SIDEBAR_KEY {
            return Ok(false);
        }
        let (Some(sections), Some(assignments)) = (
            p.get("sections").filter(|v| v.is_array()),
            p.get("assignments").filter(|v| v.is_object()),
        ) else {
            return Err(err("sidebar layout is malformed"));
        };
        // Only the fields this version knows: the reader refuses unknown ones.
        let mut layout = serde_json::Map::new();
        layout.insert("sections".into(), sections.clone());
        layout.insert("assignments".into(), assignments.clone());
        for field in ["names", "showAccountPlaylists"] {
            if let Some(v) = p.get(field).filter(|v| v.is_object()) {
                layout.insert(field.into(), v.clone());
            }
        }
        let encoded = serde_json::to_string(&Value::Object(layout)).map_err(err)?;
        self.lock_connection()?.execute(
            "INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value WHERE settings.value != excluded.value",
            params![SIDEBAR_PREFERENCE, encoded],
        ).map(|rows| rows != 0).map_err(err)
    }

    fn apply_saved_entity(&self, id: &str, dead: bool, p: &Value) -> Result<()> {
        if dead {
            return self.remove_library_entity_save(id);
        }
        let kind = p["kind"].as_str().unwrap_or("album");
        if !matches!(kind, "artist" | "album") {
            return Ok(());
        }
        let conn = self.lock_connection()?;
        if !p["entity"].is_null() {
            conn.execute(
                "INSERT INTO library_entities(id,kind,payload) VALUES(?1,?2,?3) ON CONFLICT(id) DO NOTHING",
                params![id, kind, p["entity"].to_string()],
            )
            .map_err(err)?;
        }
        conn.execute(
            "INSERT INTO library_entity_saves(id,kind,payload,explicit_saved) VALUES(?1,?2,?3,?4)
             ON CONFLICT(id) DO UPDATE SET kind=?2,payload=?3,explicit_saved=?4",
            params![
                id,
                kind,
                p["save"].to_string(),
                p["explicit"].as_i64().unwrap_or(1)
            ],
        )
        .map_err(err)?;
        Ok(())
    }

    fn apply_playlist(&self, id: &str, dead: bool, p: &Value) -> Result<()> {
        if SYSTEM_PLAYLIST_IDS.contains(&id) {
            return Ok(());
        }
        let name = p["name"]
            .as_str()
            .unwrap_or("Playlist")
            .trim()
            .chars()
            .take(120)
            .collect::<String>();
        let conn = self.lock_connection()?;
        // The batch was read before acquiring this writer. Only apply the
        // selected version if a rename hasn't superseded it in the meantime.
        if dead {
            conn.execute(
                "UPDATE collections SET deleted_at=COALESCE(deleted_at,?1) WHERE id=?2
                 AND EXISTS(SELECT 1 FROM sync_records WHERE kind=?3 AND key=?2 AND deleted=1)",
                params![chrono::Utc::now().to_rfc3339(), id, KIND_PLAYLIST],
            )
            .map_err(err)?;
            return Ok(());
        }
        conn.execute(
            "INSERT INTO collections(id,name)
             SELECT key,?2 FROM sync_records WHERE kind=?3 AND key=?1 AND deleted=0 AND fp=?4
             ON CONFLICT(id) DO UPDATE SET name=?2,deleted_at=NULL",
            params![id, name, KIND_PLAYLIST, fingerprint(KIND_PLAYLIST, p)],
        )
        .map_err(err)?;
        Ok(())
    }

    /// Order the playlist's live entry records by (position key, entry id) and
    /// rewrite the local playlist when it differs, keeping entry identities.
    fn rebuild_playlist_entries(&self, pid: &str) -> Result<()> {
        // A local edit that lands after the pending batch was merged is turned
        // into records first (inside the rebuild's own transaction); the
        // rebuild then starts over from the complete record set.
        for _ in 0..5 {
            if !self.rebuild_playlist_entries_once(pid)? {
                return Ok(());
            }
        }
        Err("the playlist kept changing while it was rebuilt".into())
    }

    /// One rebuild attempt. True when local edits were recorded instead and
    /// the attempt must be repeated.
    fn rebuild_playlist_entries_once(&self, pid: &str) -> Result<bool> {
        let mut entries: Vec<(String, String, Track)> = Vec::new(); // (pos, entry id, track)
        let mut held: Vec<String> = Vec::new();
        let mut marks: HashMap<String, bool> = HashMap::new();
        let mut observations = Vec::new();
        let prefix = format!("{pid}/");
        // '0' immediately follows '/' in the binary collation of the
        // (kind,key) primary key. The range is the exact literal prefix.
        let end = format!("{pid}0");
        // Read records and retire their pending markers under the same writer.
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        let base_key = format!("entries-base|{pid}");
        let finish = |tx: Transaction<'_>| -> Result<bool> {
            tx.execute(
                "DELETE FROM sync_meta WHERE key IN (?1,?2)",
                params![base_key, format!("unmat:entries|{pid}")],
            )
            .map_err(err)?;
            tx.commit().map_err(err)?;
            Ok(false)
        };
        let alive: Option<bool> = tx
            .query_row(
                "SELECT deleted_at IS NULL FROM collections WHERE id=?1",
                [pid],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
        if alive.is_none() {
            return Err("the playlist has not arrived yet".into());
        }
        // A previous successful rebuild can leave only individual markers.
        // Collect while those markers still distinguish unreadable records
        // from local removals, before reading the records for this rebuild.
        let marker_start = format!("unmat:{KIND_ENTRY}|{prefix}");
        let marker_end = format!("unmat:{KIND_ENTRY}|{end}");
        if alive == Some(true)
            && meta_get(&tx, &format!("unmat:entries|{pid}"))?.is_none()
            && meta_get(&tx, &base_key)?.is_none()
            && tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sync_meta WHERE key>=?1 AND key<?2)",
                    params![marker_start, marker_end],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(err)?
        {
            let device = sync_device_id_in(&tx)?;
            self.collect_playlist_entries_in(&tx, &device, pid, None)?;
        }
        tx.execute(
            "DELETE FROM sync_meta WHERE key>=?1 AND key<?2",
            params![marker_start, marker_end],
        )
        .map_err(err)?;
        if alive == Some(false) {
            return finish(tx);
        }
        {
            let mut stmt = tx
                .prepare_cached(LIVE_PLAYLIST_ENTRY_RECORDS_SQL)
                .map_err(err)?;
            let rows = stmt
                .query_map(params![KIND_ENTRY, &prefix, &end], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(err)?;
            for row in rows {
                let (key, payload) = row.map_err(err)?;
                let payload: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
                let Some(entry_id) = key.strip_prefix(&prefix) else {
                    continue;
                };
                let Ok(track) = serde_json::from_value::<Track>(payload["track"].clone()) else {
                    // Unreadable here (for example a newer app): keep the record,
                    // never treat its absence as a deletion.
                    held.push(key.clone());
                    continue;
                };
                if payload["trackId"].as_str() == Some(track.id.as_str()) {
                    if let Some(keys) = payload["radioObservations"].as_array() {
                        for key in keys
                            .iter()
                            .filter_map(Value::as_str)
                            .filter(|key| Self::valid_radio_observation(key))
                        {
                            observations.push((key.to_owned(), track.id.clone()));
                        }
                    }
                }
                if let Some(guest) = payload["guest"].as_bool() {
                    *marks.entry(track.id.clone()).or_default() |= guest;
                }
                entries.push((
                    payload["pos"].as_str().unwrap_or("").to_owned(),
                    entry_id.to_owned(),
                    track,
                ));
            }
        }
        for key in &held {
            meta_set(&tx, &format!("unmat:{KIND_ENTRY}|{key}"), "1")?;
        }
        entries.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        Self::ensure_playlist_occurrence_ids_in(&tx, pid)?;
        let local = local_entry_list(&tx, pid)?;
        let baseline = meta_get(&tx, &base_key)?
            .and_then(|value| serde_json::from_str::<Vec<(String, String, String)>>(&value).ok());
        if baseline.is_some() || meta_get(&tx, &format!("unmat:entries|{pid}"))?.is_some() {
            let base = baseline.unwrap_or_default();
            if base
                .iter()
                .map(|b| (&b.0, &b.1))
                .ne(local.iter().map(|l| (&l.0, &l.1)))
            {
                // The playlist was edited after this batch was merged: record
                // those edits, then rebuild again from the complete records.
                let device = sync_device_id_in(&tx)?;
                self.collect_playlist_entries_in(&tx, &device, pid, Some(&base))?;
                let fresh = serde_json::to_string(&local).map_err(err)?;
                meta_set(&tx, &base_key, &fresh)?;
                tx.commit().map_err(err)?;
                return Ok(true);
            }
        }
        // A record without the field (an older app) changes nothing.
        for (listing, guest) in &marks {
            tx.execute(
                "INSERT OR REPLACE INTO playlist_guest_entries(collection_id,listing_id,guest) VALUES(?1,?2,?3)",
                params![pid, listing, guest],
            )
            .map_err(err)?;
        }
        // Resolve only through the exact listing, after it has materialized.
        // A link-only update also matters when the order hasn't changed.
        let unchanged = local
            .iter()
            .map(|(id, track, _)| (id, track))
            .eq(entries.iter().map(|(_, id, track)| (id, &track.id)));
        if !unchanged {
            for (_, _, track) in &entries {
                ensure_track(&tx, track)?;
                promote_replicated_track(&tx, &track.id)?;
            }
        }
        for (key, listing) in observations {
            tx.execute("INSERT OR REPLACE INTO radio_favorite_links(observation,recording_id)
                SELECT ?1,r.id FROM catalog_listings l JOIN recordings r ON r.id=l.recording_id WHERE l.id=?2",
                params![key,listing]).map_err(err)?;
        }
        if unchanged {
            return finish(tx);
        }
        // These IDs identify occurrences, even when two positions use the same
        // recording. Reusing IDs by listing would swap their local annotations.
        let mut by_entry: HashMap<_, _> = local
            .into_iter()
            .map(|(id, _, occurrence)| (id, occurrence))
            .collect();
        let old_entries: HashSet<_> = by_entry.keys().cloned().collect();
        let occurrence_ids: Vec<_> = entries
            .iter()
            .map(|(_, entry, _)| {
                by_entry
                    .remove(entry)
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
            })
            .collect();
        write_ordered_playlist_rows(
            &tx,
            pid,
            entries
                .iter()
                .zip(&occurrence_ids)
                .map(|((_, _, track), occurrence)| (track.id.as_str(), occurrence.as_str())),
        )?;
        tx.execute("DELETE FROM sync_entry_ids WHERE playlist_id=?1", [pid])
            .map_err(err)?;
        for ((_, entry, _), occurrence) in entries.iter().zip(&occurrence_ids) {
            // A record restored to a new occurrence needs its live annotation.
            // Never replay old tombstones against a recreated local note.
            if !old_entries.contains(entry) {
                tx.execute(
                    "INSERT OR IGNORE INTO sync_meta(key,value)
                    SELECT 'unmat:'||kind||'|'||key,'absent' FROM sync_records
                    WHERE kind=?1 AND key=?2 AND deleted=0",
                    params![KIND_NOTE, format!("playlist_entry|{pid}/{entry}")],
                )
                .map_err(err)?;
            }

            tx.execute(
                "INSERT INTO sync_entry_ids(playlist_id,occurrence_id,entry_id) VALUES(?1,?2,?3)",
                params![pid, occurrence, entry],
            )
            .map_err(err)?;
        }
        finish(tx)
    }

    fn note_target(
        conn: &Connection,
        p: &Value,
        record_key: &str,
    ) -> Result<Option<(String, String)>> {
        let (kind, key) = match (p["kind"].as_str(), p["key"].as_str()) {
            (Some(k), Some(v)) => (k.to_owned(), v.to_owned()),
            _ => match record_key.split_once('|') {
                Some((k, v)) => (k.to_owned(), v.to_owned()),
                None => return Ok(None),
            },
        };
        let mut local_key = key.clone();
        if kind == "playlist_entry" {
            let Some((pid, entry)) = key.rsplit_once('/') else {
                return Ok(None);
            };
            let occ: Option<String> = conn
                .query_row(
                    "SELECT occurrence_id FROM sync_entry_ids WHERE playlist_id=?1 AND entry_id=?2
                     UNION ALL SELECT occurrence_id FROM playlist_ordered_entries
                     WHERE collection_id=?1 AND occurrence_id=?2 LIMIT 1",
                    params![pid, entry],
                    |r| r.get(0),
                )
                .optional()
                .map_err(err)?;
            let Some(occ) = occ else {
                // Only a missing live occurrence is deferred. SQL failures
                // remain errors and the durable marker is left for retry.
                return Ok(None);
            };
            local_key = format!("{pid}/{occ}");
        }
        Ok(Some((kind, local_key)))
    }

    fn live_note(
        conn: &Connection,
        kind: &str,
        local_key: &str,
        key: &str,
    ) -> Result<Option<Value>> {
        conn.query_row(
            "SELECT target_label,body,position_seconds,created_at,updated_at FROM notes
                 WHERE target_kind=?1 AND target_key=?2",
            params![kind, local_key],
            |r| {
                Ok(json!({
                    "kind": kind, "key": key,
                    "label": r.get::<_, String>(0)?,
                    "body": r.get::<_, String>(1)?,
                    "positionSeconds": r.get::<_, Option<f64>>(2)?,
                    "createdAt": r.get::<_, String>(3)?,
                    "updatedAt": r.get::<_, String>(4)?,
                }))
            },
        )
        .optional()
        .map_err(err)
    }

    // A later page can arrive long after collection. Compare this one live
    // target under the merge writer. Pending writes already have a baseline
    // and must never be mistaken for local edits or deletions here.
    fn recollect_text(conn: &Connection, device: &str, op: &SyncOp) -> Result<()> {
        let kind = op.kind.as_str();
        let key = &op.key;
        if materialization_pending(conn, kind, key)? {
            return Ok(());
        }
        let live = match kind {
            KIND_BOOKMARK => Self::live_bookmark(conn, key)?,
            KIND_NOTE => {
                let Some((target, local_key)) = Self::note_target(conn, &op.payload, key)? else {
                    return Ok(());
                };
                let Some((_, wire_key)) = key.split_once('|') else {
                    return Ok(());
                };
                Self::live_note(conn, &target, &local_key, wire_key)?
            }
            _ => return Ok(()),
        };
        let old: Option<(String, bool, String, String)> = conn
            .query_row(
                "SELECT hlc,deleted,fp,payload FROM sync_records WHERE kind=?1 AND key=?2",
                params![kind, key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(err)?;
        let dead = live.is_none();
        let fp = live
            .as_ref()
            .map(|p| fingerprint(kind, p))
            .unwrap_or_default();
        let payload = match (live, &old) {
            (None, None) => return Ok(()),
            (None, Some((_, true, _, _))) => return Ok(()),
            (None, Some((_, false, _, raw))) => serde_json::from_str(raw).map_err(err)?,
            (Some(_), Some((_, false, previous, _))) if previous == &fp => return Ok(()),
            (Some(p), _) => p,
        };
        if let Some((previous, ..)) = old {
            extend_lineage(conn, kind, key, &previous)?;
        }
        let hlc = Self::next_hlc(conn, device)?;
        write_record(conn, kind, key, &hlc, device, dead, &fp, &payload)
    }

    fn note_revision(conn: &Connection, kind: &str, local_key: &str) -> Result<Option<String>> {
        conn.query_row(
            "SELECT json_array(id,updated_at) FROM notes WHERE target_kind=?1 AND target_key=?2",
            params![kind, local_key],
            |r| r.get(0),
        )
        .optional()
        .map_err(err)
    }

    // The marker itself stores the revision. Keep the first baseline across
    // subsequent incoming writes until the live write and retirement commit.
    fn schedule_text(conn: &Connection, domain: &str, key: &str, payload: &Value) -> Result<()> {
        let marker = format!("unmat:{domain}|{key}");
        if domain == KIND_BOOKMARK {
            if meta_get(conn, &marker)?.is_none() {
                let rev = Self::bookmark_revision(conn, key)?;
                meta_set(conn, &marker, rev.as_deref().unwrap_or("absent"))?;
            }
            return Ok(());
        }
        if meta_get(conn, &marker)?.is_none() {
            let revision = match Self::note_target(conn, payload, key)? {
                Some((kind, local_key)) => Self::note_revision(conn, &kind, &local_key)?,
                None => None,
            };
            meta_set(conn, &marker, revision.as_deref().unwrap_or("absent"))?;
        }
        Ok(())
    }

    fn apply_note(&self, record_key: &str) -> Result<()> {
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        let marker = format!("unmat:{KIND_NOTE}|{record_key}");
        let Some(base) = meta_get(&tx, &marker)? else {
            return Ok(());
        };
        // Re-read under the writer. A previous replay may already have
        // consumed this marker or a later merge may have replaced the record.
        let (dead, raw, previous, origin): (bool, String, String, String) = tx
            .query_row(
                "SELECT deleted,payload,hlc,origin FROM sync_records WHERE kind=?1 AND key=?2",
                params![KIND_NOTE, record_key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .map_err(err)?;
        let p: Value = serde_json::from_str(&raw).map_err(err)?;
        Self::archive_versions(&tx, KIND_NOTE, record_key, &p)?;
        let Some((kind, local_key)) = Self::note_target(&tx, &p, record_key)? else {
            if dead {
                tx.execute("DELETE FROM sync_meta WHERE key=?1", [marker])
                    .map_err(err)?;
                tx.commit().map_err(err)?;
            }
            return Ok(());
        };
        // Legacy markers ("1") have no reliable baseline. Preserve any
        // extant text in that case too, including a recreated row with a new ID.
        let revision = Self::note_revision(&tx, &kind, &local_key)?;
        if revision.is_none() && base.starts_with('[') && !dead {
            // A captured [id, updated_at] proves a live row was deleted
            // after merge. Publish that deletion before retiring its marker.
            let device = sync_device_id_in(&tx)?;
            let hlc = Self::next_hlc(&tx, &device)?;
            extend_lineage(&tx, KIND_NOTE, record_key, &previous)?;
            write_record(&tx, KIND_NOTE, record_key, &hlc, &device, true, "", &p)?;
        } else if revision.is_some_and(|rev| rev != base) {
            let device = sync_device_id_in(&tx)?;
            let key = record_key
                .split_once('|')
                .map(|(_, k)| k)
                .unwrap_or(&local_key);
            let mut local =
                Self::live_note(&tx, &kind, &local_key, key)?.ok_or("Missing live note")?;
            // A tombstone carries the old Trash payload, not a competing edit.
            if !dead {
                if let Some(text) = loser_text(KIND_NOTE, &p, &local) {
                    let name = device_name_in(&tx, &origin)?;
                    if Self::append_conflict_text(
                        &tx, KIND_NOTE, record_key, &mut local, &text, &name,
                    )? {
                        tx.execute(
                            "UPDATE notes SET body=?1 WHERE target_kind=?2 AND target_key=?3",
                            params![local["body"].as_str(), kind, local_key],
                        )
                        .map_err(err)?;
                    }
                }
            }
            let hlc = Self::next_hlc(&tx, &device)?;
            write_record(
                &tx,
                KIND_NOTE,
                record_key,
                &hlc,
                &device,
                false,
                &fingerprint(KIND_NOTE, &local),
                &local,
            )?;
            extend_lineage(&tx, KIND_NOTE, record_key, &previous)?;
        } else if dead {
            tx.execute(
                "DELETE FROM notes WHERE target_kind=?1 AND target_key=?2",
                params![kind, local_key],
            )
            .map_err(err)?;
        } else if notes::is_note_kind(&kind) {
            tx.execute(
                "INSERT INTO notes(id,target_kind,target_key,target_label,body,position_seconds,created_at,updated_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
                 ON CONFLICT(target_kind,target_key) DO UPDATE SET target_label=?4,body=?5,position_seconds=?6,created_at=?7,updated_at=?8",
                params![
                    uuid::Uuid::new_v4().to_string(),
                    kind,
                    local_key,
                    p["label"].as_str().unwrap_or_default(),
                    p["body"].as_str().unwrap_or_default(),
                    p["positionSeconds"].as_f64(),
                    p["createdAt"].as_str().unwrap_or_default(),
                    p["updatedAt"].as_str().unwrap_or_default(),
                ],
            )
            .map_err(err)?;
        }
        tx.execute("DELETE FROM sync_meta WHERE key=?1", [marker])
            .map_err(err)?;
        tx.commit().map_err(err)
    }
}

#[cfg(test)]
thread_local! {
    static FULL_PASSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static AFTER_SNAPSHOT: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
    static TRACK_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static ENTITY_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Lost plays loaded for recovery, and the most held at once.
    static RECOVERY: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn open() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(
            &dir.path().join("l.sqlite"),
            Arc::new(crate::hooks::NoopStoreHooks),
        )
        .unwrap();
        (dir, store)
    }

    fn track(id: &str) -> Track {
        Track {
            id: format!("fixture:{id}"),
            provider: "fixture".into(),
            provider_id: id.into(),
            artist: "Artist".into(),
            title: format!("Song {id}"),
            ..Track::default()
        }
    }

    /// One-directional transfer of everything `from` has to `to`.
    fn all() -> Vec<String> {
        ALL_CATEGORIES.iter().map(|c| c.to_string()).collect()
    }

    fn push(from: &Store, to: &Store) -> ApplyOutcome {
        from.sync_collect().unwrap();
        let (ops, _) = from
            .sync_ops_for(&to.sync_vv().unwrap(), &all(), 100_000)
            .unwrap();
        to.sync_apply(&ops, &all()).unwrap()
    }

    fn settle(a: &Store, b: &Store) {
        for _ in 0..3 {
            push(a, b);
            push(b, a);
        }
    }

    #[test]
    fn library_withdrawal_in_second_chunk_preserves_only_committed_receipts() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let (_source, a) = open();
        let (dir, b) = open();
        let sender = a.sync_device_id().unwrap();
        let categories = vec![CATEGORY_LIBRARY.to_owned()];
        for i in 0..=APPLY_CHUNK {
            let key = format!("name:artist{i}");
            a.set_note("artist", &key, "Artist", "private", None)
                .unwrap();
        }
        a.sync_collect().unwrap();
        a.sync_put_local(KIND_DEVICE, &sender, &json!({"name":"A"}))
            .unwrap();
        let (mut ops, more) = a
            .sync_ops_for(&Default::default(), &categories, 100)
            .unwrap();
        assert!(!more);
        ops.retain(|op| op.kind == KIND_NOTE || op.kind == KIND_DEVICE);
        assert_eq!(ops.last().unwrap().kind, KIND_DEVICE);
        assert_eq!(ops.len(), APPLY_CHUNK + 2);
        // Device verification withdraws permission inside the second transaction,
        // after its note has been processed but before either receipt commits.
        let allowed = Arc::new(AtomicBool::new(true));
        let switch = allowed.clone();
        b.set_sync_verifier(Arc::new(move |_, _, _| {
            switch.store(false, Ordering::SeqCst);
            true
        }));
        let check = || {
            if allowed.load(Ordering::SeqCst) {
                Ok(())
            } else {
                Err("withdrawn".to_owned())
            }
        };
        assert_eq!(
            b.sync_apply_page_checked(&sender, false, &ops, &categories, false, false, &check)
                .unwrap_err(),
            "withdrawn"
        );
        drop(b);
        let b = Store::open(
            &dir.path().join("l.sqlite"),
            Arc::new(crate::hooks::NoopStoreHooks),
        )
        .unwrap();
        for (i, op) in ops.iter().enumerate() {
            assert_eq!(
                b.sync_record(&op.kind, &op.key).unwrap().is_some(),
                i < APPLY_CHUNK
            );
        }
        let vv = b.sync_vv_for(&sender).unwrap();
        let sequence = |op: &SyncOp| op.delivery.as_ref().unwrap().1.to_string();
        assert_eq!(
            vv[&cursor(&sender, KIND_NOTE, &sender)],
            sequence(&ops[APPLY_CHUNK - 1])
        );
        assert!(!vv.contains_key(&cursor(&sender, KIND_DEVICE, &sender)));
        let (remaining, _) = a.sync_ops_for(&vv, &categories, 100).unwrap();
        assert_eq!(
            remaining.iter().filter(|op| op.kind == KIND_NOTE).count(),
            1
        );
        allowed.store(true, Ordering::SeqCst);
        b.sync_apply_page_checked(
            &sender,
            false,
            &remaining,
            &categories,
            false,
            false,
            &check,
        )
        .unwrap();
        let vv = b.sync_vv_for(&sender).unwrap();
        for op in &ops[APPLY_CHUNK..] {
            assert!(b.sync_record(&op.kind, &op.key).unwrap().is_some());
            assert_eq!(vv[&cursor(&sender, &op.kind, &sender)], sequence(op));
        }
    }

    #[test]
    fn only_new_untouched_lists_defer_and_an_empty_final_page_flushes() {
        let (_da, a) = open();
        let (_db, b) = open();
        let old = a.create_collection("old").unwrap().id;
        push(&a, &b);
        let new = a.create_collection("new").unwrap().id;
        let edited = a.create_collection("edited").unwrap().id;
        for id in [&new, &old, &edited] {
            a.replace_playlist_entries(id, &[track("a"), track("b"), track("a")])
                .unwrap();
        }
        a.sync_collect().unwrap();
        let (ops, _) = a.sync_ops_for(&b.sync_vv().unwrap(), &all(), 500).unwrap();
        let peer = a.sync_device_id().unwrap();
        b.sync_apply_page(&peer, true, &ops, &all(), true, true)
            .unwrap();
        let end = b.sync_next_rebuild().unwrap();
        assert_eq!(
            b.sync_meta(&format!("unmat:entries|{new}"))
                .unwrap()
                .as_deref(),
            Some("deferred")
        );
        b.sync_collect().unwrap();
        b.sync_compact().unwrap();
        b.sync_retry_unmaterialized().unwrap();
        assert_eq!(b.sync_next_rebuild(), Some(end));
        assert_eq!(b.list_playlist_occurrences(&old).unwrap().len(), 3);
        assert!(b.list_playlist_occurrences(&new).unwrap().is_empty());
        for prefix in ["entries-base|", "unmat:entries|"] {
            assert!(b.sync_meta(&format!("{prefix}{new}")).unwrap().is_some());
        }
        b.append_playlist_entries(&edited, &[track("c")]).unwrap();
        assert_eq!(b.list_playlist_occurrences(&edited).unwrap().len(), 4);
        b.sync_apply_page(&peer, true, &[], &all(), false, false)
            .unwrap();
        assert_eq!(b.list_playlist_occurrences(&new).unwrap().len(), 3);
        assert!(b.sync_next_rebuild().is_none());
        assert!(b
            .sync_meta(&format!("unmat:entries|{new}"))
            .unwrap()
            .is_none());
    }

    #[test]
    fn a_concert_song_keeps_its_tape_through_sync() {
        let (_da, a) = open();
        let (_db, b) = open();
        let mut song = track("artist.show.tape.song");
        song.provider = "relisten".into();
        song.id = format!("relisten:{}", song.provider_id);
        song.source_url = "https://relisten.net/fixture-band/1977/05/08?source=tape".into();
        song.version = Some("Live 1977-05-08".into());
        song.track_number = Some(3);
        song.duration_seconds = Some(211.0);
        song.provenance = json!({"explicitSourceLock": true, "playbackMode": "source",
            "concert": {"showId": "show", "sourceId": "tape", "position": 3}});
        a.save_library_tracks(std::slice::from_ref(&song)).unwrap();
        let playlist = a.create_collection("Tapes").unwrap().id;
        a.replace_playlist_entries(&playlist, std::slice::from_ref(&song))
            .unwrap();
        push(&a, &b);
        let copy = b.get_track(&song.id).unwrap().unwrap();
        assert_eq!(
            (&copy.provider_id, &copy.source_url, &copy.version),
            (&song.provider_id, &song.source_url, &song.version)
        );
        assert_eq!(copy.track_number, Some(3));
        assert_eq!(copy.provenance["concert"], song.provenance["concert"]);
        assert_eq!(copy.provenance["explicitSourceLock"], true);
        assert_eq!(b.list_playlist_occurrences(&playlist).unwrap().len(), 1);

        // An older version edits the playlist and sends the song back without the marks.
        let mut older = copy.clone();
        older.title = "Renamed there".into();
        older.provenance = json!({});
        b.save_track(&older).unwrap();
        b.replace_playlist_entries(&playlist, &[track("other"), older])
            .unwrap();
        push(&b, &a);
        let back = a.get_track(&song.id).unwrap().unwrap();
        assert_eq!(back.provider_id, song.provider_id);
        assert_eq!(back.provenance["explicitSourceLock"], true);
        assert_eq!(back.provenance["concert"], song.provenance["concert"]);
        assert_eq!(a.list_playlist_occurrences(&playlist).unwrap().len(), 2);
    }

    #[test]
    fn pending_entries_survive_restart_and_old_pages_materialize_immediately() {
        let (_da, a) = open();
        let (dir, b) = open();
        let pid = a.create_collection("recover").unwrap().id;
        a.replace_playlist_entries(&pid, &[track("one"), track("one")])
            .unwrap();
        a.sync_collect().unwrap();
        let (ops, _) = a.sync_ops_for(&b.sync_vv().unwrap(), &all(), 500).unwrap();
        b.sync_apply_page("sender", true, &ops, &all(), true, true)
            .unwrap();
        assert!(b.list_playlist_occurrences(&pid).unwrap().is_empty());
        drop(b);
        let b = Store::open_for_test(&dir.path().join("l.sqlite")).unwrap();
        b.sync_collect().unwrap();
        assert_eq!(b.list_playlist_occurrences(&pid).unwrap().len(), 2);
        let (_dc, c) = open();
        c.sync_apply_page("sender", true, &ops, &all(), true, false)
            .unwrap();
        assert_eq!(c.list_playlist_occurrences(&pid).unwrap().len(), 2);
        assert!(c.sync_next_rebuild().is_none());
    }

    #[test]
    fn committed_outbox_excludes_the_immediate_relay_and_acknowledged_streams() {
        let (_da, a) = open();
        let (_db, b) = open();
        let (_dc, c) = open();
        a.create_collection("relay").unwrap();
        push(&a, &b);
        c.sync_watch_writes(Arc::new(|_| {})).unwrap();
        let relay = b.sync_device_id().unwrap();
        let (ops, _) = b.sync_ops_for(&c.sync_vv().unwrap(), &all(), 500).unwrap();
        c.sync_apply_peer_with(&relay, true, &ops, &all(), false)
            .unwrap();
        let changes = c.sync_take_changes().unwrap();
        for id in [relay.as_str(), "other"] {
            c.sync_peer_activate(id, id, &all(), "responder").unwrap();
            let mut link = c.sync_peer(id).unwrap().unwrap();
            assert_eq!(changes.pending(&link, &all()), id == "other");
            assert!(!changes.pending(&link, &[]));
            link.vv = c.sync_vv().unwrap();
            assert!(!changes.pending(&link, &all()));
            c.sync_peer_progress(id, Some(&link.vv), 0, None).unwrap();
            assert!(!c
                .sync_take_changes()
                .unwrap()
                .pending(&c.sync_peer(id).unwrap().unwrap(), &all()));
        }
    }

    #[test]
    fn idle_replacement_exchanges() {
        let (_da, a) = open();
        let (_db, b) = open();
        let songs: Vec<_> = (0..7)
            .map(|i| Track {
                id: format!("radio_song:{i}"),
                provider: "radio_song".into(),
                provider_id: i.to_string(),
                ..track(&i.to_string())
            })
            .collect();
        let library: Vec<_> = (0..500).map(|i| track(&i.to_string())).collect();
        a.save_library_tracks(&library).unwrap();
        a.save_library_tracks(&songs).unwrap();
        settle(&a, &b);
        for (i, song) in songs.iter().enumerate() {
            a.merge_recordings(&library[i].id, &[song.id.clone()])
                .unwrap();
            b.set_favorite(song, true).unwrap();
        }
        settle(&a, &b);
        let usage = || {
            let read = |file, field: &str| {
                std::fs::read_to_string(file)
                    .unwrap_or_default()
                    .lines()
                    .find(|s| s.starts_with(field))
                    .and_then(|s| s.split_whitespace().nth(1)?.parse::<u64>().ok())
                    .unwrap_or_default()
            };
            (
                read("/proc/self/io", "rchar:"),
                read("/proc/self/status", "VmRSS:"),
            )
        };
        let start = usage();
        FULL_PASSES.set(0);
        let mut emitted = 0;
        let mut delivered = 0;
        for _ in 0..30 {
            for (from, to) in [(&a, &b), (&b, &a)] {
                emitted += from.sync_collect().unwrap();
                let (ops, _) = from
                    .sync_ops_for(&to.sync_vv().unwrap(), &all(), 100_000)
                    .unwrap();
                delivered += ops.len();
                to.sync_apply(&ops, &all()).unwrap();
            }
        }
        let end = usage();
        eprintln!(
            "read={} rss KiB {} -> {} ops={emitted} full={}",
            end.0.saturating_sub(start.0),
            start.1,
            end.1,
            FULL_PASSES.get()
        );
        assert_eq!((emitted, delivered, FULL_PASSES.get()), (0, 0, 0));
        // A deliberate membership edit must still publish after a held deletion.
        let first = &songs[0];
        assert!(b.recording_is_in_library(&first.id).unwrap());
        b.set_favorite(first, false).unwrap();
        b.lock_connection()
            .unwrap()
            .execute(
                "UPDATE catalog_listings SET in_library=0 WHERE id=?1",
                [&first.id],
            )
            .unwrap();
        b.save_library_tracks(std::slice::from_ref(first)).unwrap();
        assert_eq!(b.sync_collect().unwrap(), 1);
        settle(&b, &a);
        assert_idle(&[&a, &b]);
    }

    fn assert_idle(stores: &[&Store]) {
        FULL_PASSES.set(0);
        for _ in 0..5 {
            for from in stores {
                assert_eq!(from.sync_collect().unwrap(), 0);
                for to in stores {
                    if std::ptr::eq(*from, *to) {
                        continue;
                    }
                    let (ops, more) = from
                        .sync_ops_for(&to.sync_vv().unwrap(), &all(), 100_000)
                        .unwrap();
                    assert!(
                        !more && ops.is_empty(),
                        "unexpected ops {:?}",
                        ops.iter().map(|o| &o.kind).collect::<Vec<_>>()
                    );
                    to.sync_apply(&ops, &all()).unwrap();
                }
            }
        }
        assert_eq!(FULL_PASSES.get(), 0);
    }

    #[test]
    fn idle_replacement_graphs() {
        for reverse in [false, true] {
            let (_da, a) = open();
            let (_db, b) = open();
            let (_dc, c) = open();
            let songs: Vec<_> = (0..9)
                .map(|i| Track {
                    id: format!("radio_song:{i}"),
                    provider: "radio_song".into(),
                    provider_id: i.to_string(),
                    ..track(&i.to_string())
                })
                .collect();
            a.save_library_tracks(&songs).unwrap();
            settle(&a, &b);
            settle(&a, &c);
            let pid = c.create_collection("Keep").unwrap().id;
            c.replace_playlist_entries(&pid, &songs[..2]).unwrap();
            c.set_favorite(&songs[0], true).unwrap();
            // Competing replacements, chain, opposite directions and a three-way cycle.
            for (s, old, new) in [
                (&a, 0, 1),
                (&b, 0, 2),
                (&a, 1, 3),
                (&a, 4, 5),
                (&b, 5, 4),
                (&a, 6, 7),
                (&b, 7, 8),
                (&c, 8, 6),
            ] {
                s.merge_recordings(&songs[new].id, std::slice::from_ref(&songs[old].id))
                    .unwrap();
            }
            let stores = if reverse { [&c, &b, &a] } else { [&a, &b, &c] };
            for s in stores {
                s.sync_collect().unwrap();
            }
            for _ in 0..5 {
                for i in 0..3 {
                    push(stores[i], stores[(i + 1) % 3]);
                }
            }
            for s in stores {
                for t in stores {
                    if !std::ptr::eq(s, t) {
                        push(s, t);
                    }
                }
            }
            assert_idle(&stores);
            for group in [&[4, 5][..], &[6, 7, 8][..]] {
                for s in stores {
                    assert!(group
                        .iter()
                        .any(|&i: &usize| s.recording_is_in_library(&songs[i].id).unwrap()));
                }
            }
            assert!(c.list_favorite_track_ids().unwrap().contains(&songs[0].id));
            assert_eq!(c.list_playlist_occurrences(&pid).unwrap().len(), 2);
            for song in &songs {
                let winner = |s: &Store| -> (bool, String, String) {
                    s.lock_connection()
                        .unwrap()
                        .query_row(
                            "SELECT deleted,hlc,payload FROM sync_records WHERE kind=?1 AND key=?2",
                            params![KIND_SAVED_TRACK, song.id],
                            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                        )
                        .unwrap()
                };
                assert_eq!(winner(&a), winner(&b));
                assert_eq!(winner(&a), winner(&c));
            }
        }
    }

    #[test]
    fn idle_replacement_varied_domains() {
        for seed in 0..4 {
            let (_da, a) = open();
            let (_db, b) = open();
            let (left, right) = if seed % 2 == 0 { (&a, &b) } else { (&b, &a) };
            let pid = playlist_with(left, &["first", "next", "first"]);
            let mut layout = left
                .get_json_preference(HIERARCHY_PREFERENCE)
                .unwrap()
                .unwrap();
            let folder = uuid::Uuid::new_v4().to_string();
            layout["folders"] = json!([{"id":folder,"name":"Folder","position":0}]);
            layout["playlists"][0]["folderId"] = json!(folder);
            left.set_json_preference(HIERARCHY_PREFERENCE, &layout)
                .unwrap();
            left.set_json_preference(SIDEBAR_PREFERENCE,&json!({"sections":[{"id":"s1","name":"Dance"}],"assignments":{(pid.clone()):"s1"}})).unwrap();
            let source = track("source");
            left.save_track(&source).unwrap();
            left.save_verified_playback_source(
                &source.id,
                &"a".repeat(64),
                "youtube",
                "4-XSYttqtls",
                "https://www.youtube.com/watch?v=4-XSYttqtls",
            )
            .unwrap();
            let device = left.sync_device_id().unwrap();
            left.sync_put_local(KIND_DEVICE, &device, &json!({"name":"fixture"}))
                .unwrap();
            left.sync_put_local(
                KIND_SEALED,
                "fixture/b",
                &json!({"ct":"fixture","from":device}),
            )
            .unwrap();
            let h = history(left);
            let other = history(right);
            h.0.lock()
                .unwrap()
                .insert("one".into(), json!({"count":seed}));
            left.set_note("artist", "name:x", "X", "body", None)
                .unwrap();
            left.create_track_bookmark("src:1", None, &track("first"), 12.0, Some("Intro"))
                .unwrap();
            left.set_json_preference(
                "radioStations.v1",
                &json!([{"id":"station","name":"radio"}]),
            )
            .unwrap();
            let mut settings = left.settings().unwrap();
            settings.play_radio_on_click = !settings.play_radio_on_click;
            left.save_settings(&settings).unwrap();
            settle(left, right);
            for (s, provider) in [(left, "spotify"), (right, "youtube")] {
                if seed & 1 == 0 {
                    s.set_json_preference(
                        "remotePlaylists.v1",
                        &json!({"bindings":[{"collectionId":pid,"provider":provider}]}),
                    )
                    .unwrap();
                }
                if seed != 0 {
                    let entity =
                        json!({"kind":"artist","save":{},"explicit":1,"entity":{"local":provider}});
                    s.apply_saved_entity("artist:x", false, &entity).unwrap();
                }
                s.sync_collect().unwrap();
            }
            settle(left, right);
            settle(right, left);
            assert_idle(&[left, right]);
            assert_eq!(other.0.lock().unwrap()["one"], json!({"count":seed}));
        }
    }

    #[test]
    fn idle_replacement_oversized_warning() {
        let (_d, s) = open();
        let mut big = track("big");
        big.title = "x".repeat(MAX_PAYLOAD_BYTES);
        s.save_library_tracks(&[big]).unwrap();
        for _ in 0..3 {
            assert!(s.sync_collect().is_err());
        }
        FULL_PASSES.set(0);
        for _ in 0..5 {
            assert!(s.sync_collect().is_err());
            assert!(s
                .sync_delivery_warning("peer")
                .unwrap()
                .unwrap()
                .contains("saved_track"));
            assert!(s
                .sync_meta("local-limit-keys")
                .unwrap()
                .unwrap()
                .contains("fixture:big"));
        }
        assert_eq!(FULL_PASSES.get(), 0);
        s.save_library_tracks(&[track("big")]).unwrap();
        assert_eq!(s.sync_collect().unwrap(), 1);
        assert!(s.sync_delivery_warning("peer").unwrap().is_none());
    }

    #[test]
    fn full_collection_ignores_browsing_and_unchanged_saves() {
        let (_d, s) = open();
        let songs: Vec<_> = ["one", "two", "three"].map(track).into();
        s.save_library_tracks(&songs).unwrap();
        let listed = track("listed");
        s.cache_track(&listed).unwrap();
        let pid = s.create_collection("Mix").unwrap().id;
        s.replace_playlist_entries(&pid, &[songs[0].clone(), listed.clone()])
            .unwrap();
        for _ in 0..4 {
            s.sync_collect().unwrap();
        }
        let expect = |full: bool, ops: bool, what: &str| {
            FULL_PASSES.set(0);
            assert_eq!(s.sync_collect().unwrap() > 0, ops, "{what}");
            assert_eq!(FULL_PASSES.get() > 0, full, "{what}");
            for _ in 0..3 {
                s.sync_collect().unwrap();
            }
        };
        let sql = |text: &str| {
            s.lock_connection().unwrap().execute_batch(text).unwrap();
        };
        // What an active host does all day.
        let found: Vec<_> = (0..30).map(|i| track(&format!("found{i}"))).collect();
        s.cache_missing_tracks(&found).unwrap();
        expect(false, false, "search results are cached");
        for found in &found {
            s.cache_track(found).unwrap();
        }
        expect(false, false, "a page is opened again");
        for song in songs.iter().chain([&listed]) {
            s.cache_track(song).unwrap();
        }
        s.save_library_tracks(&songs).unwrap();
        expect(false, false, "unchanged tracks are saved again");
        let mut refreshed = songs[0].clone();
        refreshed.genre = Some("House".into());
        s.cache_track(&refreshed).unwrap();
        expect(false, false, "a provider refreshes metadata");
        sql("UPDATE catalog_listings SET updated_at='2026-12-22T00:00:00Z',source_url=source_url,sort_projection_revision=NULL;
             UPDATE recordings SET version='Mix',favorite=favorite,manual_metadata=manual_metadata;
             UPDATE collections SET deleted_at=deleted_at;");
        expect(false, false, "columns outside the snapshot change");
        s.merge_recordings(&found[0].id, std::slice::from_ref(&found[1].id))
            .unwrap();
        for _ in 0..3 {
            s.sync_collect().unwrap();
        }
        sql("DELETE FROM catalog_listings WHERE id='fixture:found5'");
        expect(false, false, "a cached listing is pruned");

        // Real edits are still collected on the next tick.
        s.save_library_tracks(&found[2..3]).unwrap();
        expect(true, true, "a cached track is saved");
        s.save_library_tracks(&[track("brand new")]).unwrap();
        expect(true, true, "a new track is saved");
        sql("UPDATE catalog_listings SET in_library=0 WHERE id='fixture:two'");
        expect(true, true, "a track is removed");
        s.merge_recordings(&songs[0].id, std::slice::from_ref(&songs[2].id))
            .unwrap();
        expect(true, true, "saved tracks are merged");
        s.replace_playlist_entries(&pid, &[listed.clone(), songs[0].clone()])
            .unwrap();
        expect(true, true, "a playlist is reordered");
        s.set_favorite(&songs[0], true).unwrap();
        expect(true, false, "a saved track is liked");
        let mut big = songs[0].clone();
        big.title = "x".repeat(MAX_PAYLOAD_BYTES);
        s.save_library_tracks(&[big]).unwrap();
        expect(true, false, "metadata nears the size limit");
    }

    #[test]
    fn unchanged_play_history_is_not_read_again() {
        #[derive(Default)]
        struct Plays {
            rows: std::sync::Mutex<BTreeMap<String, Value>>,
            revision: std::sync::atomic::AtomicU64,
            reads: std::sync::atomic::AtomicUsize,
        }
        use std::sync::atomic::Ordering::SeqCst;
        impl SyncDomain for Plays {
            fn kind(&self) -> &'static str {
                KIND_HISTORY
            }
            fn category(&self) -> &'static str {
                CATEGORY_HISTORY
            }
            fn snapshot(&self) -> std::result::Result<Vec<(String, Value)>, String> {
                self.reads.fetch_add(1, SeqCst);
                Ok(self.rows.lock().unwrap().clone().into_iter().collect())
            }
            fn revision(&self) -> Option<(u64, i64)> {
                Some((self.revision.load(SeqCst), 0))
            }
            fn apply(&self, key: &str, dead: bool, p: &Value) -> std::result::Result<(), String> {
                let mut rows = self.rows.lock().unwrap();
                if dead {
                    rows.remove(key);
                } else {
                    rows.insert(key.into(), p.clone());
                }
                self.revision.fetch_add(1, SeqCst);
                Ok(())
            }
        }
        let (_da, a) = open();
        let (_db, b) = open();
        let (pa, pb) = (Arc::new(Plays::default()), Arc::new(Plays::default()));
        a.register_sync_domain(pa.clone()).unwrap();
        b.register_sync_domain(pb.clone()).unwrap();
        let quiet = |s: &Store, plays: &Plays| {
            for _ in 0..3 {
                s.sync_collect().unwrap();
            }
            plays.reads.store(0, SeqCst);
            for i in 0..5 {
                // Browsing and saving elsewhere does not read the history either.
                s.save_library_tracks(&[track(&format!("busy{i}"))])
                    .unwrap();
                s.sync_collect().unwrap();
                assert_eq!(s.sync_collect().unwrap(), 0);
            }
            assert_eq!(plays.reads.load(SeqCst), 0);
        };
        pa.apply("one", false, &json!({"playedAt":"x"})).unwrap();
        settle(&a, &b);
        assert!(pb.rows.lock().unwrap().contains_key("one"));
        quiet(&a, &pa);
        quiet(&b, &pb);
        // New plays and removals are still found at the next collection.
        pb.apply("two", false, &json!({"playedAt":"y"})).unwrap();
        assert_eq!(b.sync_collect().unwrap(), 1);
        pb.apply("one", true, &Value::Null).unwrap();
        assert_eq!(b.sync_collect().unwrap(), 1);
        settle(&a, &b);
        assert_eq!(pa.rows.lock().unwrap().keys().collect::<Vec<_>>(), ["two"]);
        quiet(&a, &pa);
        // So is a record lost here while the history stayed the same.
        a.lock_connection()
            .unwrap()
            .execute(
                "DELETE FROM sync_records WHERE kind=?1 AND key='two'",
                [KIND_HISTORY],
            )
            .unwrap();
        assert_eq!(a.sync_collect().unwrap(), 1);
    }

    #[test]
    fn unmerged_track_with_a_live_record_is_collected() {
        // A live record held back by a merge here: once the listing stands
        // alone and unsaved again, the comparison has to run.
        let (_da, a) = open();
        let (_db, b) = open();
        let (old, new) = (track("old"), track("new"));
        b.save_library_tracks(&[old.clone(), new.clone()]).unwrap();
        b.merge_recordings(&new.id, std::slice::from_ref(&old.id))
            .unwrap();
        for _ in 0..4 {
            b.sync_collect().unwrap();
        }
        a.save_library_tracks(std::slice::from_ref(&old)).unwrap();
        push(&a, &b);
        for _ in 0..3 {
            assert_eq!(b.sync_collect().unwrap(), 0);
        }
        b.lock_connection()
            .unwrap()
            .execute(
                "UPDATE catalog_listings SET recording_id=id,in_library=0 WHERE id=?1",
                [&old.id],
            )
            .unwrap();
        assert_eq!(b.sync_collect().unwrap(), 1);
    }

    #[test]
    fn corrections_from_another_device_stop_an_automatic_merge_and_survive_a_replacement() {
        let edit = |s: &Store, id: &str| {
            s.lock_connection()
                .unwrap()
                .execute(
                    "UPDATE recordings SET manual_metadata='{\"bpm\":98}' WHERE id=?1",
                    [id],
                )
                .unwrap();
        };
        let bpm = |s: &Store, id: &str| s.get_track(id).unwrap().unwrap().bpm;
        let saved = |s: &Store, id: &str| s.recording_is_in_library(id).unwrap();
        let [x, y] = ["x", "y"].map(track);

        // Corrected on A, then synced: B holds the correction and may not merge the song by itself.
        let (_da, a) = open();
        let (_db, b) = open();
        a.save_library_tracks(&[x.clone(), y.clone()]).unwrap();
        assert!(a.may_merge_automatically(&x.id).unwrap());
        edit(&a, &x.id);
        settle(&a, &b);
        assert_eq!(bpm(&b, &x.id), Some(98.0));
        assert!(b.may_merge_automatically(&y.id).unwrap());
        assert!(!b.may_merge_automatically(&x.id).unwrap());
        assert!(b.merge_recording_automatically(&y.id, &x.id).is_err());
        settle(&a, &b);
        for s in [&a, &b] {
            assert!(saved(s, &x.id));
            assert_eq!(bpm(s, &x.id), Some(98.0));
        }

        // Corrected on A before it heard of B's automatic merge: A keeps its copy.
        let (_da, a) = open();
        let (_db, b) = open();
        a.save_library_tracks(&[x.clone(), y.clone()]).unwrap();
        settle(&a, &b);
        b.merge_recording_automatically(&y.id, &x.id).unwrap();
        edit(&a, &x.id);
        settle(&a, &b);
        settle(&a, &b);
        assert!(saved(&a, &x.id));
        assert_eq!(bpm(&a, &x.id), Some(98.0));
        assert_idle(&[&a, &b]);
    }

    #[test]
    fn replaced_duplicates_leave_when_the_replacement_moved_on() {
        let saved = |s: &Store, id: &str| s.recording_is_in_library(id).unwrap();
        // The replacement was itself replaced while the other device was away.
        let (_da, a) = open();
        let (_db, b) = open();
        let (_dc, c) = open();
        let [x, y, z, w] = ["x", "y", "z", "w"].map(track);
        a.save_library_tracks(&[x.clone(), y.clone(), z.clone()])
            .unwrap();
        settle(&a, &b);
        settle(&a, &c);
        a.merge_recordings(&y.id, std::slice::from_ref(&x.id))
            .unwrap();
        a.sync_collect().unwrap();
        a.merge_recordings(&z.id, std::slice::from_ref(&y.id))
            .unwrap();
        for s in [&b, &c] {
            settle(&a, s);
        }
        settle(&b, &c);
        for s in [&b, &c] {
            assert!(!saved(s, &x.id) && !saved(s, &y.id) && saved(s, &z.id));
        }
        assert_idle(&[&a, &b, &c]);

        // The replacement was then deleted by the user.
        let (_da, a) = open();
        let (_db, b) = open();
        a.save_library_tracks(&[x.clone(), y.clone()]).unwrap();
        settle(&a, &b);
        a.merge_recordings(&y.id, std::slice::from_ref(&x.id))
            .unwrap();
        a.sync_collect().unwrap();
        a.lock_connection()
            .unwrap()
            .execute(
                "UPDATE catalog_listings SET in_library=0 WHERE id=?1",
                [&y.id],
            )
            .unwrap();
        settle(&a, &b);
        assert!(!saved(&b, &x.id) && !saved(&b, &y.id));
        assert_idle(&[&a, &b]);

        // The merge named a listing that is linked to the surviving recording,
        // and the receiving device had linked something to the old one.
        let (_da, a) = open();
        let (_db, b) = open();
        a.save_library_tracks(&[x.clone(), y.clone(), z.clone()])
            .unwrap();
        settle(&a, &b);
        b.save_library_tracks(std::slice::from_ref(&w)).unwrap();
        b.merge_recordings(&x.id, std::slice::from_ref(&w.id))
            .unwrap();
        a.merge_recordings(&z.id, std::slice::from_ref(&y.id))
            .unwrap();
        a.merge_recordings(&y.id, std::slice::from_ref(&x.id))
            .unwrap();
        assert_eq!(
            a.sync_meta(&format!("replaced|{}", x.id))
                .unwrap()
                .as_deref(),
            Some(z.id.as_str())
        );
        settle(&a, &b);
        assert!(!saved(&b, &x.id) && saved(&b, &z.id));
        assert_idle(&[&a, &b]);
    }

    #[test]
    fn kept_duplicate_leaves_once_its_replacement_arrives() {
        let (_da, a) = open();
        let (_db, b) = open();
        let (old, new) = (track("old"), track("new"));
        a.save_library_tracks(std::slice::from_ref(&old)).unwrap();
        settle(&a, &b);
        a.save_library_tracks(std::slice::from_ref(&new)).unwrap();
        a.merge_recordings(&new.id, std::slice::from_ref(&old.id))
            .unwrap();
        a.sync_collect().unwrap();
        let (ops, _) = a.sync_ops_for(&b.sync_vv().unwrap(), &all(), 100).unwrap();
        let (first, rest): (Vec<_>, Vec<_>) = ops.into_iter().partition(|op| op.key == old.id);
        b.sync_apply(&first, &all()).unwrap();
        assert!(b.recording_is_in_library(&old.id).unwrap());
        b.sync_apply(&rest, &all()).unwrap();
        assert!(b.recording_is_in_library(&new.id).unwrap());
        assert!(!b.recording_is_in_library(&old.id).unwrap());
        settle(&a, &b);
        assert_idle(&[&a, &b]);
    }

    #[test]
    fn held_back_source_matches_never_delete_the_peers_and_return_later() {
        let fingerprint = "a".repeat(64);
        let url = "https://www.youtube.com/watch?v=4-XSYttqtls";
        let song = track("song");
        let key = format!("{}|{fingerprint}|youtube", song.id);
        let live = |s: &Store| s.sync_record(KIND_PLAYBACK_SOURCE, &key).unwrap().is_some();
        let source = |s: &Store| {
            s.verified_playback_source(&song.id, &fingerprint, "youtube")
                .unwrap()
                .is_some()
        };
        for linked in [false, true] {
            let (_da, a) = open();
            let (_db, b) = open();
            a.save_track(&song).unwrap();
            a.save_verified_playback_source(&song.id, &fingerprint, "youtube", "4-XSYttqtls", url)
                .unwrap();
            b.cache_track(&song).unwrap();
            if linked {
                b.cache_track(&track("other")).unwrap();
                b.merge_recordings("fixture:other", std::slice::from_ref(&song.id))
                    .unwrap();
            }
            // The link carries sources, not the library.
            let sources = vec![CATEGORY_SOURCES.to_string()];
            a.sync_collect().unwrap();
            let (ops, _) = a
                .sync_ops_for(&b.sync_vv().unwrap(), &sources, 100)
                .unwrap();
            assert_eq!(b.sync_apply(&ops, &sources).unwrap().applied, 1);
            for _ in 0..3 {
                assert_eq!(b.sync_collect().unwrap(), 0);
            }
            assert!(live(&b));
            assert_eq!(source(&b), !linked);
            // The track becomes an ordinary saved track here.
            b.lock_connection()
                .unwrap()
                .execute(
                    "UPDATE catalog_listings SET recording_id=id,in_library=1 WHERE id=?1",
                    [&song.id],
                )
                .unwrap();
            assert_eq!(b.sync_collect().unwrap(), 1, "only the saved track");
            assert!(live(&b) && source(&b));
            // From here on removing the match is a real deletion again.
            b.lock_connection()
                .unwrap()
                .execute("DELETE FROM verified_playback_sources", [])
                .unwrap();
            assert_eq!(b.sync_collect().unwrap(), 1);
            assert!(!live(&b));
        }
    }

    #[test]
    fn settings_from_a_newer_version_are_acknowledged_and_ignored() {
        let (_d, s) = open();
        let now = chrono::Utc::now().timestamp_millis();
        let op = |n: u64, key: &str, payload: Value| SyncOp {
            delivery: Some(("peer".into(), n as _)),
            base: None,
            ancestors: vec![],
            archived_text: None,
            kind: KIND_SETTING.into(),
            key: key.into(),
            hlc: format_hlc(now, n as _, "origin"),
            origin: "origin".into(),
            deleted: false,
            payload,
        };
        let receipts = || {
            s.lock_connection()
                .unwrap()
                .query_row(
                    "SELECT COALESCE(MAX(seq),0) FROM sync_receipts WHERE sender='peer' AND stream='setting'",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap()
        };
        let outcome = s
            .sync_apply(
                &[
                    op(1, "addedInANewerVersion", json!(true)),
                    op(2, "crossfadeSeconds", json!(9)),
                ],
                &all(),
            )
            .unwrap();
        assert_eq!((outcome.applied, outcome.rejected), (1, 0));
        assert_eq!(receipts(), 2);
        assert!(s
            .sync_record(KIND_SETTING, "addedInANewerVersion")
            .unwrap()
            .is_none());
        assert_eq!(s.sync_collect().unwrap(), 0);
        // Real faults still stop the stream: a device setting, a broken clock,
        // and an unknown key after a refused record.
        let mut skewed = op(3, "addedInANewerVersion", json!(true));
        skewed.hlc = format_hlc(now + 30 * 24 * 3600 * 1000, 3, "origin");
        assert_eq!(s.sync_apply(&[skewed], &all()).unwrap().rejected, 1);
        let outcome = s
            .sync_apply(
                &[
                    op(4, "musicDirectory", json!("/etc")),
                    op(5, "addedInANewerVersion", json!(true)),
                ],
                &all(),
            )
            .unwrap();
        assert_eq!((outcome.applied, outcome.rejected), (0, 1));
        assert_eq!(receipts(), 2);
        assert_ne!(s.settings().unwrap().music_directory, "/etc");
    }

    #[test]
    fn idle_replacement_missing_target_and_legacy_echo() {
        let (_da, a) = open();
        let (_db, b) = open();
        let song = track("old");
        let target = track("new");
        a.save_library_tracks(std::slice::from_ref(&song)).unwrap();
        settle(&a, &b);
        a.save_library_tracks(std::slice::from_ref(&target))
            .unwrap();
        a.merge_recordings(&target.id, std::slice::from_ref(&song.id))
            .unwrap();
        a.sync_collect().unwrap();
        let (ops, _) = a.sync_ops_for(&b.sync_vv().unwrap(), &all(), 100).unwrap();
        let deletion = ops.iter().find(|op| op.key == song.id).unwrap();
        assert_eq!(deletion.payload["replacedBy"], target.id);
        b.sync_apply(std::slice::from_ref(deletion), &all())
            .unwrap();
        assert!(b.recording_is_in_library(&song.id).unwrap());
        assert_eq!(b.sync_collect().unwrap(), 0);
        // An older collector publishes its retained copy as a new live save.
        let payload = json!({"trackId":song.id,"track":song});
        {
            let conn = b.lock_connection().unwrap();
            let device = sync_device_id_in(&conn).unwrap();
            let hlc = Store::next_hlc(&conn, &device).unwrap();
            write_record(
                &conn,
                KIND_SAVED_TRACK,
                &song.id,
                &hlc,
                &device,
                false,
                &fingerprint(KIND_SAVED_TRACK, &payload),
                &payload,
            )
            .unwrap();
        }
        push(&b, &a);
        assert_eq!(a.sync_collect().unwrap(), 0);
        settle(&a, &b);
        assert_idle(&[&a, &b]);
        assert!(a.recording_is_in_library(&target.id).unwrap());
        assert!(b.recording_is_in_library(&song.id).unwrap());
    }

    #[test]
    fn idle_replacement_backoff() {
        let (_d, s) = open();
        let now = std::time::Instant::now();
        let flips: Vec<_> = (0..7)
            .map(|i| ("peer".to_owned(), KIND_SAVED_TRACK.to_owned(), i))
            .collect();
        let mut watch = s.sync_flips.lock().unwrap();
        for _ in 0..3 {
            assert!(watch.observe(&flips, now).is_empty());
        }
        assert_eq!(
            watch.observe(&flips, now),
            BTreeMap::from([(KIND_SAVED_TRACK.to_owned(), 7)])
        );
        assert!(watch.observe(&flips, now).is_empty());
        drop(watch);
        assert!(s
            .sync_apply_peer_with("peer", true, &[], &all(), true)
            .is_err());
        s.sync_apply_peer_with("other", true, &[], &all(), true)
            .unwrap();
        s.sync_apply_peer_with("peer", true, &[], &all(), false)
            .unwrap();
        let later = now + std::time::Duration::from_secs(1300);
        let mut watch = s.sync_flips.lock().unwrap();
        assert!(watch.observe(&flips, later).is_empty());
        assert!(watch.paused.is_empty());
    }

    fn entry_titles(store: &Store, pid: &str) -> Vec<String> {
        store
            .list_playlist_occurrences(pid)
            .unwrap()
            .iter()
            .map(|o| o.listing_id.clone())
            .collect()
    }

    #[test]
    fn synced_playback_sources_wait_for_missing_listings_but_never_follow_relinked_ones() {
        let (_da, sender) = open();
        let (_db, receiver) = open();
        let original = track("original");
        let late = track("late");
        let survivor = track("survivor");
        let fingerprint = "a".repeat(64);
        let video = "4-XSYttqtls";
        let url = format!("https://www.youtube.com/watch?v={video}");
        for item in [&original, &late] {
            sender.save_track(item).unwrap();
            sender
                .save_verified_playback_source(&item.id, &fingerprint, "youtube", video, &url)
                .unwrap();
        }
        sender.sync_collect().unwrap();
        let (ops, _) = sender
            .sync_ops_for(&receiver.sync_vv().unwrap(), &all(), 100_000)
            .unwrap();
        let sources: Vec<_> = ops
            .into_iter()
            .filter(|op| op.kind == KIND_PLAYBACK_SOURCE)
            .collect();
        receiver.sync_apply(&sources, &all()).unwrap();
        assert_eq!(receiver.sync_unmaterialized().unwrap().len(), 2);
        // Hints that wait for their song are nothing to tell the person about.
        assert_eq!(receiver.sync_unapplied_changes().unwrap(), 0);

        for item in [&original, &late, &survivor] {
            receiver.save_track(item).unwrap();
        }
        receiver
            .merge_recordings(&survivor.id, std::slice::from_ref(&original.id))
            .unwrap();
        assert_eq!(receiver.sync_retry_unmaterialized().unwrap(), 0);
        receiver.sync_collect().unwrap();
        assert!(receiver
            .sync_record(
                KIND_PLAYBACK_SOURCE,
                &format!("{}|{fingerprint}|youtube", original.id)
            )
            .unwrap()
            .is_some());
        assert!(receiver
            .verified_playback_source(&survivor.id, &fingerprint, "youtube")
            .unwrap()
            .is_none());
        assert_eq!(
            receiver
                .verified_playback_source(&late.id, &fingerprint, "youtube")
                .unwrap()
                .unwrap()
                .permanent_url,
            url
        );
    }

    #[test]
    fn entries_that_arrive_before_their_playlist_are_built_once_it_is_here() {
        let (_da, a) = open();
        let (_db, b) = open();
        let pid = a.create_collection("Late playlist").unwrap().id;
        let tracks: Vec<Track> = (0..5).map(|n| track(&format!("late{n}"))).collect();
        for t in &tracks {
            a.save_track(t).unwrap();
        }
        a.replace_playlist_entries(&pid, &tracks).unwrap();
        a.sync_collect().unwrap();
        let (ops, _) = a
            .sync_ops_for(&b.sync_vv().unwrap(), &all(), 100_000)
            .unwrap();
        let (playlist, rest): (Vec<_>, Vec<_>) =
            ops.into_iter().partition(|o| o.kind == KIND_PLAYLIST);
        // Entries (and their tracks) first, the playlist record in a later batch.
        b.sync_apply(&rest, &all()).unwrap();
        assert!(b.list_playlist_occurrences(&pid).unwrap().is_empty());
        b.sync_apply(&playlist, &all()).unwrap();
        b.sync_retry_unmaterialized().unwrap();
        assert_eq!(entry_titles(&b, &pid).len(), 5, "no entries are lost");
    }

    #[test]
    fn entry_notes_that_arrive_before_their_playlist_survive_the_late_build() {
        let (_da, a) = open();
        let (_db, b) = open();
        let pid = a.create_collection("Late notes").unwrap().id;
        let tracks: Vec<Track> = (0..3).map(|n| track(&format!("ln{n}"))).collect();
        for t in &tracks {
            a.save_track(t).unwrap();
        }
        a.replace_playlist_entries(&pid, &tracks).unwrap();
        let occ = a.list_playlist_occurrences(&pid).unwrap();
        a.set_note(
            "playlist_entry",
            &notes::entry_note_key(&pid, &occ[1].occurrence_id),
            "Two",
            "keep me",
            None,
        )
        .unwrap();
        a.sync_collect().unwrap();
        let (ops, _) = a
            .sync_ops_for(&b.sync_vv().unwrap(), &all(), 100_000)
            .unwrap();
        let (playlist, rest): (Vec<_>, Vec<_>) =
            ops.into_iter().partition(|o| o.kind == KIND_PLAYLIST);
        b.sync_apply(&rest, &all()).unwrap();
        b.sync_apply(&playlist, &all()).unwrap();
        b.sync_retry_unmaterialized().unwrap();
        b.sync_retry_unmaterialized().unwrap();
        let bocc = b.list_playlist_occurrences(&pid).unwrap();
        assert_eq!(bocc.len(), 3);
        let key = notes::entry_note_key(&pid, &bocc[1].occurrence_id);
        assert_eq!(
            b.get_note("playlist_entry", &key).unwrap().unwrap().body,
            "keep me"
        );
        // Nothing may be published as a deletion of the note.
        b.sync_collect().unwrap();
        let dead: i64 = b
            .lock_connection()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM sync_records WHERE kind=?1 AND deleted<>0",
                [KIND_NOTE],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(dead, 0, "the late note is never tombstoned");
    }

    #[test]
    fn records_received_before_an_interruption_are_never_sent_back_as_deletions() {
        let (_da, a) = open();
        let (_db, b) = open();
        let pid = a.create_collection("Interrupted").unwrap().id;
        let tracks: Vec<Track> = (0..3).map(|n| track(&format!("int{n}"))).collect();
        for t in &tracks {
            a.save_track(t).unwrap();
        }
        a.replace_playlist_entries(&pid, &tracks).unwrap();
        a.set_note("track", "fixture:int0", "Song", "remember", None)
            .ok();
        a.sync_collect().unwrap();
        let (ops, _) = a
            .sync_ops_for(&b.sync_vv().unwrap(), &all(), 100_000)
            .unwrap();
        assert!(!ops.is_empty());
        // The process stops after the records are durable, before they are
        // written into the live tables.
        b.sync_apply_records(&ops, &all(), true).unwrap();
        assert!(b.list_playlist_occurrences(&pid).unwrap().is_empty());
        assert!(!b.sync_unmaterialized().unwrap().is_empty());
        // Restart: the next collection must not tombstone what was received.
        b.sync_collect().unwrap();
        let dead: i64 = b
            .lock_connection()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM sync_records WHERE deleted<>0",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(dead, 0, "received records must not become tombstones");
        // Replaying the pending work completes the materialization.
        let left = b.sync_retry_unmaterialized().unwrap();
        assert_eq!(left, 0, "{:?}", b.sync_unmaterialized().unwrap());
        assert_eq!(entry_titles(&b, &pid).len(), 3);
        assert!(b.sync_unmaterialized().unwrap().is_empty());
    }

    fn merge_fourth(a: &Store, b: &Store, pid: &str) {
        b.save_track(&track("4")).unwrap();
        b.replace_playlist_entries(pid, &["1", "2", "3", "4"].map(track))
            .unwrap();
        b.sync_collect().unwrap();
        let (ops, _) = b.sync_ops_for(&a.sync_vv().unwrap(), &all(), 1000).unwrap();
        a.sync_apply_records(&ops, &all(), false).unwrap();
        assert!(a
            .sync_meta(&format!("unmat:entries|{pid}"))
            .unwrap()
            .is_some());
    }

    #[test]
    fn recovery_pending_individual_entry_preserves_local_edits() {
        let (_da, a, _db, b, pid) = synced_playlist_pair();
        merge_fourth(&a, &b, &pid);
        let conn = a.lock_connection().unwrap();
        assert_eq!(
            conn.execute(
                "UPDATE sync_records SET payload=json_set(payload,'$.track',null)
            WHERE kind=?1 AND json_extract(payload,'$.track.id')='fixture:4'",
                [KIND_ENTRY]
            )
            .unwrap(),
            1
        );
        drop(conn);
        assert_eq!(a.sync_retry_unmaterialized().unwrap(), 1);
        assert!(a.sync_unmaterialized().unwrap()[0].starts_with("unmat:playlist_entry|"));
        a.save_track(&track("5")).unwrap();
        a.replace_playlist_entries(&pid, &["3", "5", "1"].map(track))
            .unwrap();
        a.lock_connection()
            .unwrap()
            .execute_batch(
                "CREATE TEMP TRIGGER interrupt BEFORE DELETE ON sync_meta
             WHEN old.key LIKE 'unmat:playlist_entry|%'
             BEGIN SELECT RAISE(ABORT,'interrupted'); END;",
            )
            .unwrap();
        assert_eq!(a.sync_retry_unmaterialized().unwrap(), 1);
        a.lock_connection()
            .unwrap()
            .execute_batch("DROP TRIGGER interrupt")
            .unwrap();
        for _ in 0..2 {
            assert_eq!(a.sync_retry_unmaterialized().unwrap(), 1);
            assert_eq!(
                entry_titles(&a, &pid),
                ["fixture:3", "fixture:5", "fixture:1"]
            );
        }
    }

    #[test]
    fn recovery_pending_note_conflict_rolls_back_with_marker() {
        let (_da, a) = open();
        let (_db, b) = open();
        b.set_note("artist", "name:x", "X", "incoming", None)
            .unwrap();
        b.sync_collect().unwrap();
        let (ops, _) = b.sync_ops_for(&a.sync_vv().unwrap(), &all(), 100).unwrap();
        a.sync_apply_records(&ops, &all(), false).unwrap();
        a.set_note("artist", "name:x", "X", "local", None).unwrap();
        a.lock_connection()
            .unwrap()
            .execute_batch(
                "CREATE TEMP TRIGGER interrupt BEFORE DELETE ON sync_meta
             WHEN old.key LIKE 'unmat:note|%'
             BEGIN SELECT RAISE(ABORT,'interrupted'); END;",
            )
            .unwrap();
        a.sync_retry_unmaterialized().unwrap_err();
        assert_eq!(a.sync_conflict_log(10).unwrap().0, 0);
        assert_eq!(
            a.get_note("artist", "name:x").unwrap().unwrap().body,
            "local"
        );
        a.lock_connection()
            .unwrap()
            .execute_batch("DROP TRIGGER interrupt")
            .unwrap();
        assert_eq!(a.sync_retry_unmaterialized().unwrap(), 0);
        let body = a.get_note("artist", "name:x").unwrap().unwrap().body;
        assert!(body.contains("local") && body.contains("incoming"));
        assert_eq!(a.sync_conflict_log(10).unwrap().0, 1);
    }

    #[test]
    fn recovery_pending_entry_note_edit() {
        pending_entry_note(false);
    }

    #[test]
    fn recovery_pending_entry_note_recreated_after_tombstone() {
        pending_entry_note(true);
    }

    fn pending_entry_note(delete: bool) {
        let (_da, a, _db, b, pid) = synced_playlist_pair();
        let key = |store: &Store| {
            notes::entry_note_key(
                &pid,
                &store.list_playlist_occurrences(&pid).unwrap()[0].occurrence_id,
            )
        };
        let kind = "playlist_entry";
        a.set_note(kind, &key(&a), "X", "original", None).unwrap();
        settle(&a, &b);
        if delete {
            b.delete_note(kind, &key(&b)).unwrap();
        } else {
            b.set_note(kind, &key(&b), "X", "incoming", None).unwrap();
        }
        merge_fourth(&a, &b, &pid);
        assert!(a
            .sync_unmaterialized()
            .unwrap()
            .iter()
            .any(|m| m.starts_with("unmat:note|")));
        if delete {
            a.delete_note(kind, &key(&a)).unwrap();
        }
        a.set_note(kind, &key(&a), "X", "local", None).unwrap();
        a.sync_collect().unwrap();
        let body = a.get_note(kind, &key(&a)).unwrap().unwrap().body;
        assert!(body.contains("local"), "{body}");
        if delete {
            assert_eq!(body, "local");
        } else {
            assert!(body.contains("incoming"), "{body}");
            assert_eq!(a.sync_conflict_log(10).unwrap().0, 1);
        }
        settle(&a, &b);
        assert_eq!(b.get_note(kind, &key(&b)).unwrap().unwrap().body, body);
    }

    #[test]
    fn recovery_marker_is_cleared_only_after_live_rows_change() {
        let (_da, a, _db, b, pid) = synced_playlist_pair();
        merge_fourth(&a, &b, &pid);
        a.lock_connection().unwrap().execute_batch(
            "CREATE TEMP TRIGGER guard BEFORE DELETE ON sync_meta
             WHEN old.key LIKE 'unmat:entries|%' AND
             (SELECT count(*) FROM playlist_ordered_entries WHERE collection_id=substr(old.key,15))<>4
             BEGIN SELECT RAISE(ABORT,'premature clear'); END;"
        ).unwrap();
        assert_eq!(a.sync_retry_unmaterialized().unwrap(), 0);
        assert_eq!(entry_titles(&a, &pid).len(), 4);
    }

    #[test]
    fn recovery_stale_batch_precollects_once_per_transaction() {
        let (_da, a, _db, _b, _pid) = synced_playlist_pair();
        let (ops, _) = a.sync_ops_for(&BTreeMap::new(), &all(), 100).unwrap();
        let entry = ops.into_iter().find(|o| o.kind == KIND_ENTRY).unwrap();
        PRECOLLECTIONS.with(|n| n.set(0));
        let stale = a
            .sync_apply_with(&vec![entry; APPLY_CHUNK + 1], &all(), false)
            .unwrap();
        assert_eq!(stale.stale, APPLY_CHUNK + 1);
        PRECOLLECTIONS.with(|n| assert_eq!(n.get(), 2));
    }

    #[test]
    fn recovery_preserves_reorders_even_without_a_valid_base() {
        for base in [None, Some("broken"), Some("")] {
            let (_da, a, _db, b, pid) = synced_playlist_pair();
            merge_fourth(&a, &b, &pid);
            let key = format!("entries-base|{pid}");
            match base {
                None => {}
                Some("") => a.sync_delete_meta(&key).unwrap(),
                Some(value) => a.sync_set_meta(&key, value).unwrap(),
            }
            a.replace_playlist_entries(&pid, &["3", "1", "2"].map(track))
                .unwrap();
            a.sync_retry_unmaterialized().unwrap();
            let mut titles = entry_titles(&a, &pid);
            assert_eq!(titles.len(), 4);
            titles.retain(|id| id != "fixture:4");
            assert_eq!(titles, ["fixture:3", "fixture:1", "fixture:2"]);
            settle(&a, &b);
            assert_eq!(entry_titles(&a, &pid), entry_titles(&b, &pid));
        }
    }

    #[test]
    fn a_guest_entry_stays_a_guest_entry_on_a_paired_device() {
        let (_da, a, _db, b, pid) = synced_playlist_pair();
        let added = track("guest-added");
        a.mark_guest_playlist_entries(&pid, std::slice::from_ref(&added.id))
            .unwrap();
        a.add_to_collection(&pid, std::slice::from_ref(&added))
            .unwrap();
        settle(&a, &b);
        assert!(entry_titles(&b, &pid).contains(&added.id));
        assert!(!b.track_in_shared_playlists(&added.id, None).unwrap());
        a.clear_guest_playlist_entries(&pid, std::slice::from_ref(&added.id))
            .unwrap();
        settle(&a, &b);
        assert!(b.track_in_shared_playlists(&added.id, None).unwrap());
    }

    #[test]
    fn recovery_upgrades_legacy_members_before_merging() {
        let (_da, a, _db, b, pid) = synced_playlist_pair();
        let conn = a.lock_connection().unwrap();
        conn.execute(
            "DELETE FROM playlist_ordered_entries WHERE collection_id=?1",
            [&pid],
        )
        .unwrap();
        conn.execute(
            "DELETE FROM playlist_ordered_collections WHERE collection_id=?1",
            [&pid],
        )
        .unwrap();
        conn.execute("DELETE FROM sync_records WHERE kind=?1", [KIND_ENTRY])
            .unwrap();
        drop(conn);
        merge_fourth(&a, &b, &pid);
        a.sync_retry_unmaterialized().unwrap();
        assert_eq!(entry_titles(&a, &pid).len(), 4);
    }

    #[test]
    fn recovery_leaves_edited_and_recreated_annotations_alone() {
        let (_da, a, _db, b, pid) = synced_playlist_pair();
        let rows = a.list_playlist_occurrences(&pid).unwrap();
        let keys = [0, 1].map(|i| notes::entry_note_key(&pid, &rows[i].occurrence_id));
        for key in &keys {
            a.set_note("playlist_entry", key, "X", "old", None).unwrap();
        }
        a.sync_collect().unwrap();
        a.delete_note("playlist_entry", &keys[1]).unwrap();
        a.sync_collect().unwrap();
        merge_fourth(&a, &b, &pid);
        for key in &keys {
            a.set_note("playlist_entry", key, "X", "new", None).unwrap();
        }
        a.sync_retry_unmaterialized().unwrap();
        for key in &keys {
            assert_eq!(
                a.get_note("playlist_entry", key).unwrap().unwrap().body,
                "new"
            );
        }
    }

    #[test]
    fn recovery_collect_retries_and_skips_unwritten_updates() {
        let (_da, a) = open();
        let (_db, b) = open();
        a.set_note("artist", "name:x", "X", "old", None).unwrap();
        settle(&a, &b);
        b.set_note("artist", "name:x", "X", "new", None).unwrap();
        b.sync_collect().unwrap();
        let (ops, _) = b.sync_ops_for(&a.sync_vv().unwrap(), &all(), 100).unwrap();
        a.sync_apply_records(&ops, &all(), false).unwrap();
        a.lock_connection().unwrap().execute_batch("CREATE TEMP TRIGGER block BEFORE UPDATE ON notes BEGIN SELECT RAISE(ABORT,'busy'); END;").unwrap();
        a.sync_collect().unwrap_err();
        assert_eq!(
            a.sync_record(KIND_NOTE, "artist|name:x")
                .unwrap()
                .unwrap()
                .1["body"],
            "new"
        );
        a.lock_connection()
            .unwrap()
            .execute_batch("DROP TRIGGER block")
            .unwrap();
        a.sync_collect().unwrap();
        assert_eq!(a.get_note("artist", "name:x").unwrap().unwrap().body, "new");
    }

    #[test]
    fn recovery_conflict_survives_failed_note_storage() {
        let (_da, a) = open();
        let (_db, b) = open();
        for (store, text) in [(&a, "left"), (&b, "right")] {
            store.set_note("artist", "name:x", "X", text, None).unwrap();
            store.sync_collect().unwrap();
        }
        let (ops, _) = b.sync_ops_for(&a.sync_vv().unwrap(), &all(), 100).unwrap();
        a.lock_connection().unwrap().execute_batch("CREATE TEMP TRIGGER block BEFORE UPDATE ON notes BEGIN SELECT RAISE(ABORT,'busy'); END;").unwrap();
        a.sync_apply_with(&ops, &all(), false).unwrap_err();
        let payload = a
            .sync_record(KIND_NOTE, "artist|name:x")
            .unwrap()
            .unwrap()
            .1;
        let body = payload["body"].as_str().unwrap();
        assert!(body.contains("left") && body.contains("right"));
        assert_eq!(a.sync_conflict_log(10).unwrap().0, 1);
        a.lock_connection()
            .unwrap()
            .execute_batch("DROP TRIGGER block")
            .unwrap();
        a.sync_retry_unmaterialized().unwrap();
        assert_eq!(a.get_note("artist", "name:x").unwrap().unwrap().body, body);
    }

    #[test]
    fn recovery_pending_setting_is_not_overwritten_by_live_default() {
        let (_da, a) = open();
        let (_db, b) = open();
        let mut settings = b.settings().unwrap();
        settings.play_radio_on_click = !settings.play_radio_on_click;
        b.save_settings(&settings).unwrap();
        b.sync_collect().unwrap();
        let (ops, _) = b.sync_ops_for(&a.sync_vv().unwrap(), &all(), 100).unwrap();
        a.lock_connection().unwrap().execute_batch("CREATE TEMP TRIGGER block_setting BEFORE INSERT ON settings WHEN new.key='application' BEGIN SELECT RAISE(ABORT,'busy'); END;").unwrap();
        a.sync_apply_with(&ops, &all(), false).unwrap();
        a.sync_collect().unwrap();
        assert_eq!(
            a.sync_record(KIND_SETTING, "playRadioOnClick")
                .unwrap()
                .unwrap()
                .1,
            json!(settings.play_radio_on_click)
        );
        a.lock_connection()
            .unwrap()
            .execute_batch("DROP TRIGGER block_setting")
            .unwrap();
        a.sync_collect().unwrap();
        assert_eq!(
            a.settings().unwrap().play_radio_on_click,
            settings.play_radio_on_click
        );
    }

    fn synced_playlist_pair() -> (tempfile::TempDir, Store, tempfile::TempDir, Store, String) {
        let (da, a) = open();
        let (db, b) = open();
        let pid = playlist_with(&a, &["1", "2", "3"]);
        settle(&a, &b);
        assert_eq!(entry_titles(&b, &pid).len(), 3);
        (da, a, db, b, pid)
    }

    #[test]
    fn a_local_playlist_edit_made_before_an_uncollected_apply_survives_it() {
        let (_da, a, _db, b, pid) = synced_playlist_pair();
        // The peer adds a song; this device adds another one and has not
        // collected it yet when the incoming operation is applied.
        let mut peer_tracks: Vec<Track> = ["1", "2", "3", "4"].map(track).to_vec();
        b.save_track(&peer_tracks[3]).unwrap();
        b.replace_playlist_entries(&pid, &peer_tracks).unwrap();
        b.sync_collect().unwrap();
        let (ops, _) = b
            .sync_ops_for(&a.sync_vv().unwrap(), &all(), 100_000)
            .unwrap();
        peer_tracks.clear();
        a.save_track(&track("5")).unwrap();
        let mut mine: Vec<Track> = ["1", "2", "3", "5"].map(track).to_vec();
        a.replace_playlist_entries(&pid, &mine).unwrap();
        mine.clear();
        a.sync_apply_with(&ops, &all(), false).unwrap();
        let titles = entry_titles(&a, &pid);
        assert!(titles.contains(&"fixture:4".to_owned()), "{titles:?}");
        assert!(titles.contains(&"fixture:5".to_owned()), "{titles:?}");
        assert_eq!(titles.len(), 5, "{titles:?}");
        // And it travels back to the peer.
        settle(&a, &b);
        assert_eq!(entry_titles(&b, &pid).len(), 5);
    }

    #[test]
    fn a_rename_survives_a_stale_materialization_and_collection_snapshot() {
        let (_da, a, _db, b, pid) = synced_playlist_pair();
        b.rename_collection(&pid, "Incoming").unwrap();
        let (ops, _) = b.sync_ops_for(&a.sync_vv().unwrap(), &all(), 100).unwrap();
        let (_, touched) = a.sync_apply_records(&ops, &all(), false).unwrap();
        let (_, selected) = a.sync_record(KIND_PLAYLIST, &pid).unwrap().unwrap();
        assert_eq!(selected["name"], "Incoming");
        a.rename_collection(&pid, "Local").unwrap();
        a.apply_playlist(&pid, false, &selected).unwrap();
        assert_eq!(a.list_collections().unwrap()[0].name, "Local");
        assert!(!still_present(
            &a.lock_connection().unwrap(),
            &(KIND_PLAYLIST.to_owned(), pid.clone()),
            &selected
        )
        .unwrap());
        a.sync_materialize(&touched).unwrap();
        settle(&a, &b);
        assert_eq!(b.list_collections().unwrap()[0].name, "Local");
    }

    #[test]
    fn a_mirror_rename_survives_an_incoming_name_selected_before_the_file_edit() {
        let (_da, a, _db, b, pid) = synced_playlist_pair();
        b.rename_collection(&pid, "Incoming").unwrap();
        let (ops, _) = b.sync_ops_for(&a.sync_vv().unwrap(), &all(), 100).unwrap();
        a.sync_apply_records(&ops, &all(), false).unwrap();
        let (_, selected) = a.sync_record(KIND_PLAYLIST, &pid).unwrap().unwrap();
        assert_eq!(selected["name"], "Incoming");
        let read = a.playlist_revision(&pid).unwrap();
        let tracks = a.list_tracks("collection", Some(&pid)).unwrap();
        let result = a
            .replace_playlist_if_revision(&pid, &tracks, None, Some("File"), &read)
            .unwrap();
        assert!(matches!(result, Replacement::Committed(_)));
        a.apply_playlist(&pid, false, &selected).unwrap();
        assert_eq!(a.list_collections().unwrap()[0].name, "File");
    }

    #[test]
    fn a_local_playlist_edit_between_merge_and_rebuild_survives() {
        let (_da, a, _db, b, pid) = synced_playlist_pair();
        let peer_tracks: Vec<Track> = ["1", "2", "3", "4"].map(track).to_vec();
        b.save_track(&peer_tracks[3]).unwrap();
        b.replace_playlist_entries(&pid, &peer_tracks).unwrap();
        b.sync_collect().unwrap();
        let (ops, _) = b
            .sync_ops_for(&a.sync_vv().unwrap(), &all(), 100_000)
            .unwrap();
        a.sync_collect().unwrap();
        let (_, touched) = a.sync_apply_records(&ops, &all(), false).unwrap();
        // The edit arrives after the batch was merged, before the rebuild:
        // a song is added and another removed.
        a.save_track(&track("5")).unwrap();
        let mine: Vec<Track> = ["1", "3", "5"].map(track).to_vec();
        a.replace_playlist_entries(&pid, &mine).unwrap();
        a.sync_materialize(&touched).unwrap();
        let titles = entry_titles(&a, &pid);
        assert!(titles.contains(&"fixture:4".to_owned()), "{titles:?}");
        assert!(titles.contains(&"fixture:5".to_owned()), "{titles:?}");
        assert!(!titles.contains(&"fixture:2".to_owned()), "{titles:?}");
        settle(&a, &b);
        assert_eq!(entry_titles(&a, &pid), entry_titles(&b, &pid));
        assert!(entry_titles(&b, &pid).contains(&"fixture:5".to_owned()));
    }

    #[test]
    fn a_sequential_note_edit_replaces_the_text_instead_of_keeping_both() {
        let (_da, a) = open();
        let (_db, b) = open();
        a.save_track(&track("1")).unwrap();
        let bm = a
            .create_track_bookmark("src:1", None, &track("1"), 12.0, Some("Intro"))
            .unwrap();
        a.set_note("artist", "name:artist", "Artist", "Meet at noon", None)
            .unwrap();
        settle(&a, &b);
        // B has A's version and deliberately replaces it.
        b.set_note("artist", "name:artist", "Artist", "Meet at three", None)
            .unwrap();
        settle(&a, &b);
        for store in [&a, &b] {
            assert_eq!(
                store
                    .get_note("artist", "name:artist")
                    .unwrap()
                    .unwrap()
                    .body,
                "Meet at three"
            );
        }
        assert_eq!(a.sync_conflict_log(10).unwrap().0, 0, "no conflict");
        // A bookmark note behaves the same way.
        a.update_track_bookmark(&bm.id, "Intro", "first note")
            .unwrap();
        settle(&a, &b);
        b.update_track_bookmark(&bm.id, "Intro", "replaced on b")
            .unwrap();
        settle(&a, &b);
        assert_eq!(
            a.get_track_bookmark(&bm.id).unwrap().unwrap().note,
            "replaced on b"
        );
        assert_eq!(a.sync_conflict_log(10).unwrap().0, 0);
        // Genuinely concurrent edits still keep both texts.
        a.set_note("artist", "name:artist", "Artist", "A says one", None)
            .unwrap();
        b.set_note("artist", "name:artist", "Artist", "B says two", None)
            .unwrap();
        settle(&a, &b);
        let merged = a.get_note("artist", "name:artist").unwrap().unwrap().body;
        assert!(
            merged.contains("A says one") && merged.contains("B says two"),
            "{merged:?}"
        );
    }

    #[test]
    fn hlc_strings_order_by_time_then_counter_then_origin() {
        assert!(format_hlc(5, 0, "a") < format_hlc(5, 1, "a"));
        assert!(format_hlc(5, 9, "a") < format_hlc(6, 0, "a"));
        assert!(format_hlc(5, 0, "a") < format_hlc(5, 0, "b"));
        assert_eq!(parse_hlc(&format_hlc(7, 3, "dev")), Some((7, 3, "dev")));
    }

    #[test]
    fn position_keys_are_strictly_between_neighbours() {
        let mut keys: Vec<String> = Vec::new();
        keys.push(position_between(None, None));
        // Insert repeatedly at deterministic pseudo-random slots.
        let mut seed = 7u64;
        for _ in 0..400 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let at = (seed >> 33) as usize % (keys.len() + 1);
            let a = at.checked_sub(1).map(|i| keys[i].as_str());
            let b = keys.get(at).map(String::as_str);
            let k = position_between(a, b);
            assert!(
                a.map_or(true, |a| a < k.as_str()) && b.map_or(true, |b| k.as_str() < b),
                "{a:?} {k} {b:?}"
            );
            keys.insert(at, k);
        }
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(sorted, keys);
    }

    #[test]
    fn assign_positions_keeps_valid_keys_and_fixes_moved_entries() {
        let kept = assign_positions(&[Some("A".into()), Some("C".into()), Some("E".into())]);
        assert_eq!(kept, ["A", "C", "E"]);
        // Entry 1 moved before entry 0.
        let moved = assign_positions(&[Some("C".into()), Some("A".into()), Some("E".into())]);
        assert!(moved.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(moved[0], "C");
        let fresh = assign_positions(&[None, None, None]);
        assert!(fresh.windows(2).all(|w| w[0] < w[1]));
    }

    /// Audit 6: only the moved entry may get a new record.
    #[test]
    fn moving_one_entry_rewrites_one_key_and_never_revives_a_concurrent_deletion() {
        // Who exchanges first, and whose edit carries the later clock.
        for (move_last, a_first) in [(false, false), (false, true), (true, false), (true, true)] {
            let (_da, a) = open();
            let (_db, b) = open();
            let pid = playlist_with(&a, &["A", "B", "C", "D"]);
            settle(&a, &b);
            assert_eq!(a.sync_collect().unwrap(), 0);
            let list = |ids: &[&str]| ids.iter().map(|i| track(i)).collect::<Vec<_>>();
            let move_d = || {
                a.replace_playlist_entries(&pid, &list(&["D", "A", "B", "C"]))
                    .unwrap();
                assert_eq!(a.sync_collect().unwrap(), 1, "one record for one move");
            };
            let delete_b = || {
                b.replace_playlist_entries(&pid, &list(&["A", "C", "D"]))
                    .unwrap();
                assert_eq!(b.sync_collect().unwrap(), 1, "one record for one deletion");
            };
            if move_last {
                delete_b();
                move_d();
            } else {
                move_d();
                delete_b();
            }
            if a_first {
                settle(&a, &b);
            } else {
                settle(&b, &a);
            }
            for store in [&a, &b] {
                assert_eq!(
                    entry_titles(store, &pid),
                    ["fixture:D", "fixture:A", "fixture:C"]
                );
                assert_eq!(store.sync_collect().unwrap(), 0);
            }
        }
    }

    /// Keys real databases already hold: long tails, equal keys, foreign characters.
    #[test]
    fn existing_keys_stay_valid_and_only_a_full_gap_touches_neighbours() {
        let own = |keys: &[&str]| -> Vec<Option<String>> {
            keys.iter()
                .map(|k| (!k.is_empty()).then(|| (*k).to_owned()))
                .collect()
        };
        let changed = |stored: &[Option<String>]| {
            let keys = assign_positions(stored);
            assert!(keys.windows(2).all(|w| w[0] < w[1]), "{keys:?}");
            let kept = |(old, new): (&Option<String>, &String)| old.as_ref() == Some(new);
            stored.iter().zip(&keys).filter(|p| !kept(*p)).count()
        };
        // The chain an older build made by appending, then one more song.
        let mut old: Vec<Option<String>> = Vec::new();
        for z in 0..500 {
            for digit in ["V", "k", "s", "w", "y"] {
                old.push(Some(format!("{}{digit}", "z".repeat(z))));
            }
        }
        assert_eq!(changed(&old), 0);
        old.push(None);
        assert_eq!(changed(&old), 1);
        // A move over any distance rewrites one key.
        let moved = old.remove(1_000);
        old.insert(3, moved);
        assert_eq!(changed(&old), 2);
        // Only keys past the limit are rebalanced.
        let long = |n: usize| Some(format!("{}V", "z".repeat(n)));
        assert_eq!(changed(&[long(10), long(4_090), long(5_000), None]), 2);
        // No key fits between a key and itself plus a zero.
        assert_eq!(changed(&own(&["A", "", "A0", "C"])), 2);
        assert_eq!(changed(&own(&["~", "", "a"])), 3);
        // Equal keys with something new between them.
        let tied = [
            (Some("V"), "a"),
            (None, "new"),
            (Some("V"), "b"),
            (Some("k"), "c"),
        ];
        let keys = assign_entry_positions(&tied);
        assert!(keys.windows(2).all(|w| w[0] < w[1]), "{keys:?}");
        assert_eq!((keys[0].as_str(), keys[3].as_str()), ("V", "k"));
        assert_eq!(
            assign_entry_positions(&[(Some("V"), "a"), (Some("V"), "b")]),
            ["V", "V"]
        );
    }

    #[test]
    fn random_moves_rewrite_one_key_each() {
        let mut keys: Vec<Option<String>> = assign_positions(&vec![None; 300])
            .into_iter()
            .map(Some)
            .collect();
        let mut seed = 11u64;
        let mut random = |below: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize % below
        };
        for _ in 0..2_000 {
            let moved = keys.remove(random(300));
            keys.insert(random(300), moved);
            let next = assign_positions(&keys);
            assert!(next.windows(2).all(|w| w[0] < w[1]));
            let rewritten = keys
                .iter()
                .zip(&next)
                .filter(|(old, new)| old.as_ref() != Some(*new))
                .count();
            assert!(rewritten <= 1, "{rewritten}");
            keys = next.into_iter().map(Some).collect();
        }
    }

    /// Two devices can choose the same key for different entries. The entry id
    /// orders them, so nothing has to be rewritten.
    #[test]
    fn equal_position_keys_are_not_rewritten_on_every_device() {
        let (_da, a) = open();
        let (_db, b) = open();
        let pid = playlist_with(&a, &["1", "2"]);
        settle(&a, &b);
        let list = |ids: &[&str]| ids.iter().map(|i| track(i)).collect::<Vec<_>>();
        a.replace_playlist_entries(&pid, &list(&["1", "A", "2"]))
            .unwrap();
        b.replace_playlist_entries(&pid, &list(&["1", "B", "2"]))
            .unwrap();
        a.sync_collect().unwrap();
        b.sync_collect().unwrap();
        push(&a, &b);
        push(&b, &a);
        assert_eq!(a.sync_collect().unwrap(), 0);
        assert_eq!(b.sync_collect().unwrap(), 0);
        assert_eq!(entry_titles(&a, &pid), entry_titles(&b, &pid));
    }

    /// Audit 10: a new long playlist needs short keys and one pass.
    #[test]
    fn a_new_long_playlist_gets_short_keys_in_one_pass() {
        for count in [1_000usize, 10_000, 100_000] {
            let started = std::time::Instant::now();
            let keys = assign_positions(&vec![None; count]);
            assert!(keys.windows(2).all(|w| w[0] < w[1]));
            let longest = keys.iter().map(String::len).max().unwrap();
            assert!(longest <= 4, "{count} entries: longest key {longest}");
            assert!(started.elapsed() < std::time::Duration::from_secs(5));
        }
    }

    #[test]
    fn adding_songs_one_at_a_time_keeps_keys_short() {
        let mut last = position_between(None, None);
        let mut first = last.clone();
        for _ in 0..10_000 {
            let next = position_between(Some(&last), None);
            assert!(last < next);
            last = next;
            let before = position_between(None, Some(&first));
            assert!(before < first && !before.is_empty());
            first = before;
        }
        assert!(last.len() <= 8 && first.len() <= 8, "{last} {first}");
    }

    #[test]
    fn bookmarks_and_notes_sync_both_ways_and_deletes_become_tombstones() {
        let (_da, a) = open();
        let (_db, b) = open();
        a.save_track(&track("1")).unwrap();
        let bm = a
            .create_track_bookmark("src:1", None, &track("1"), 12.0, Some("Intro"))
            .unwrap();
        a.set_note("artist", "name:artist", "Artist", "from a", None)
            .unwrap();
        b.set_note("album", "album:artist|x", "X", "from b", None)
            .unwrap();
        settle(&a, &b);
        assert_eq!(b.get_track_bookmark(&bm.id).unwrap().unwrap().name, "Intro");
        assert_eq!(
            b.get_note("artist", "name:artist").unwrap().unwrap().body,
            "from a"
        );
        assert_eq!(
            a.get_note("album", "album:artist|x").unwrap().unwrap().body,
            "from b"
        );
        a.delete_track_bookmark(&bm.id).unwrap();
        settle(&a, &b);
        assert!(b.get_track_bookmark(&bm.id).unwrap().is_none());
        // Nothing echoes once converged.
        assert_eq!(a.sync_collect().unwrap() + b.sync_collect().unwrap(), 0);
    }

    #[test]
    fn concurrent_edits_converge_to_one_winner_and_count_the_conflict() {
        let (_da, a) = open();
        let (_db, b) = open();
        a.set_note("artist", "name:x", "X", "base", None).unwrap();
        settle(&a, &b);
        a.set_note("artist", "name:x", "X", "edit on a", None)
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        b.set_note("artist", "name:x", "X", "edit on b", None)
            .unwrap();
        // A change is stamped when it is collected, not when it is made. Two
        // collects in the same millisecond tie on time and counter and fall back
        // to the random device id, so keep b's collect strictly later than a's.
        a.sync_collect().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        b.sync_collect().unwrap();
        let before = push(&a, &b);
        let after = push(&b, &a);
        settle(&a, &b);
        let wa = a.get_note("artist", "name:x").unwrap().unwrap().body;
        let wb = b.get_note("artist", "name:x").unwrap().unwrap().body;
        assert_eq!(wa, wb);
        assert!(wa.starts_with("edit on b"), "later write wins: {wa}");
        assert!(
            wa.contains("Note (from") && wa.contains("edit on a"),
            "the other edit is kept as a second note: {wa}"
        );
        assert_eq!(wa.matches("edit on a").count(), 1, "kept once, not echoed");
        assert!(before.conflicts + after.conflicts >= 1);
        // The device that saw the stale edit first merged it and logged the conflict once.
        let (ta, la) = a.sync_conflict_log(10).unwrap();
        let (tb, lb) = b.sync_conflict_log(10).unwrap();
        let (total, log) = if tb >= ta { (tb, lb) } else { (ta, la) };
        assert!(total >= 1 && log[0]["keptBoth"] == true, "{log:?}");
    }

    #[test]
    fn delete_beats_older_edit_and_recreate_beats_tombstone() {
        let (_da, a) = open();
        let (_db, b) = open();
        let bm = a
            .create_track_bookmark("src:1", None, &track("1"), 1.0, Some("one"))
            .unwrap();
        settle(&a, &b);
        let old_ops = a.sync_ops_for(&BTreeMap::new(), &all(), 1000).unwrap().0;
        a.delete_track_bookmark(&bm.id).unwrap();
        a.sync_collect().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        b.update_track_bookmark(&bm.id, "renamed on b", "").unwrap();
        settle(&a, &b);
        // b's edit is newer than a's delete, so the bookmark survives with b's name.
        assert_eq!(
            a.get_track_bookmark(&bm.id).unwrap().unwrap().name,
            "renamed on b"
        );
        // Now delete on b: tombstone wins everywhere, nothing older revives it.
        std::thread::sleep(std::time::Duration::from_millis(5));
        b.delete_track_bookmark(&bm.id).unwrap();
        settle(&a, &b);
        assert!(a.get_track_bookmark(&bm.id).unwrap().is_none());
        assert!(b.get_track_bookmark(&bm.id).unwrap().is_none());
        // Replaying the old create is stale.
        let first = old_ops
            .iter()
            .find(|o| !o.deleted && o.kind == KIND_BOOKMARK)
            .unwrap()
            .clone();
        assert_eq!(b.sync_apply(&[first], &all()).unwrap().applied, 0);
    }

    fn playlist_with(store: &Store, ids: &[&str]) -> String {
        let pid = store.create_collection("Mix").unwrap().id;
        let tracks: Vec<Track> = ids.iter().map(|i| track(i)).collect();
        store.replace_playlist_entries(&pid, &tracks).unwrap();
        pid
    }

    #[test]
    fn reassigned_radio_favorite_survives_restart_and_resync() {
        let (_da, a) = open();
        let (db, b) = open();
        let pid = playlist_with(&a, &["first", "second"]);
        a.set_json_preference(FAVORITES_PREFERENCE, &json!({"favoritesPlaylistId":pid}))
            .unwrap();
        let key = format!("radio_song:{}#album:studio", "a".repeat(64));
        for id in ["first", "second"] {
            a.add_favorite(&pid, &track(id), Some(&key)).unwrap();
            settle(&a, &b);
            assert_eq!(b.favorite_radio_observations().unwrap(), [key.clone()]);
        }
        drop(b);
        let b = Store::open(
            &db.path().join("l.sqlite"),
            Arc::new(crate::hooks::NoopStoreHooks),
        )
        .unwrap();
        settle(&a, &b);
        b.unlike_radio_observation(&pid, &key).unwrap();
        settle(&a, &b);
        for store in [&a, &b] {
            assert!(
                store
                    .get_track(&track("first").id)
                    .unwrap()
                    .unwrap()
                    .favorite
            );
            assert!(
                !store
                    .get_track(&track("second").id)
                    .unwrap()
                    .unwrap()
                    .favorite
            );
        }
    }

    #[test]
    fn radio_link_follows_an_already_synced_favorite() {
        let (_da, a) = open();
        let (_db, b) = open();
        let pid = playlist_with(&a, &["resolved"]);
        a.set_json_preference(FAVORITES_PREFERENCE, &json!({"favoritesPlaylistId":pid}))
            .unwrap();
        a.set_favorite(&track("resolved"), true).unwrap();
        settle(&a, &b);
        let key = format!("radio_song:{}#album:studio", "a".repeat(64));
        a.add_favorite(&pid, &track("resolved"), Some(&key))
            .unwrap();
        settle(&a, &b);
        assert_eq!(b.favorite_radio_observations().unwrap(), [key.clone()]);
        b.unlike_radio_observation(&pid, &key.replace("studio", "live"))
            .unwrap();
        assert!(
            b.get_track(&track("resolved").id)
                .unwrap()
                .unwrap()
                .favorite
        );
        b.unlike_radio_observation(&pid, &key).unwrap();
        assert!(
            !b.get_track(&track("resolved").id)
                .unwrap()
                .unwrap()
                .favorite
        );
        settle(&a, &b);
        assert!(a.favorite_radio_observations().unwrap().is_empty());
    }

    #[test]
    fn a_device_that_already_holds_the_group_favorites_merges_its_old_list_on_upgrade() {
        let (_dd, desktop) = open();
        let (_dp, phone) = open();
        let desktop_id = playlist_with(&desktop, &["1", "unliked", "2"]);
        desktop
            .set_json_preference(
                FAVORITES_PREFERENCE,
                &json!({"favoritesPlaylistId": desktop_id}),
            )
            .unwrap();
        desktop.sync_collect().unwrap();
        desktop
            .remove_from_collection(&desktop_id, &[track("unliked").id])
            .unwrap();
        desktop.sync_collect().unwrap();
        let phone_id = playlist_with(&phone, &["unliked", "2", "4", "3"]);
        phone
            .set_json_preference(
                FAVORITES_PREFERENCE,
                &json!({"favoritesPlaylistId": phone_id}),
            )
            .unwrap();
        phone.sync_collect().unwrap();
        // Simulate a phone that already received the newer group selection
        // on a previous build, which refused to adopt it while it had likes.
        let mut ops = desktop
            .sync_ops_for(&BTreeMap::new(), &all(), 1000)
            .unwrap()
            .0;
        let winner = ops
            .iter_mut()
            .find(|op| op.kind == KIND_SETTING && op.key == FAVORITES_KEY)
            .unwrap();
        winner.hlc = format_hlc(
            chrono::Utc::now().timestamp_millis() + 1000,
            0,
            &winner.origin,
        );
        let winner = winner.clone();
        phone
            .sync_apply_with(
                &ops.into_iter()
                    .filter(|op| op.key != FAVORITES_KEY)
                    .collect::<Vec<_>>(),
                &all(),
                false,
            )
            .unwrap();
        {
            let conn = phone.lock_connection().unwrap();
            write_record(
                &conn,
                KIND_SETTING,
                FAVORITES_KEY,
                &winner.hlc,
                &winner.origin,
                false,
                &fingerprint(KIND_SETTING, &winner.payload),
                &winner.payload,
            )
            .unwrap();
        }
        assert_eq!(
            phone
                .get_json_preference(FAVORITES_PREFERENCE)
                .unwrap()
                .unwrap()[FAVORITES_KEY],
            phone_id
        );
        settle(&phone, &desktop);
        for store in [&desktop, &phone] {
            assert_eq!(
                store
                    .get_json_preference(FAVORITES_PREFERENCE)
                    .unwrap()
                    .unwrap()[FAVORITES_KEY],
                desktop_id
            );
            assert_eq!(
                entry_titles(store, &desktop_id),
                ["fixture:1", "fixture:2", "fixture:4", "fixture:3"]
            );
            assert_eq!(
                entry_titles(store, &phone_id),
                ["fixture:unliked", "fixture:2", "fixture:4", "fixture:3"]
            );
            for id in ["1", "2", "3", "4"] {
                assert!(store.get_track(&track(id).id).unwrap().unwrap().favorite);
            }
            assert!(
                !store
                    .get_track(&track("unliked").id)
                    .unwrap()
                    .unwrap()
                    .favorite
            );
        }
        phone
            .remove_from_collection(&desktop_id, &[track("4").id])
            .unwrap();
        settle(&phone, &desktop);
        assert_eq!(
            entry_titles(&desktop, &desktop_id),
            ["fixture:1", "fixture:2", "fixture:3"]
        );
        assert_eq!(
            entry_titles(&phone, &desktop_id),
            entry_titles(&desktop, &desktop_id)
        );
    }

    #[test]
    fn library_only_replays_missed_liked_songs_through_a_hub_without_settings() {
        let (_da, a) = open();
        let (_dh, hub) = open();
        let (_db, b) = open();
        let library = vec![CATEGORY_LIBRARY.to_owned()];
        let liked = track("liked");
        let target = playlist_with(&a, &["liked"]);
        a.set_json_preference(
            FAVORITES_PREFERENCE,
            &json!({"favoritesPlaylistId": target}),
        )
        .unwrap();
        a.sync_collect().unwrap();
        let later = playlist_with(&a, &["later"]);
        a.sync_collect().unwrap();
        {
            let mut conn = a.lock_connection().unwrap();
            let origin = sync_device_id_in(&conn).unwrap();
            let tx = conn.transaction().unwrap();
            let clock = Store::next_hlc(&tx, &origin).unwrap();
            let theme = json!("dark");
            write_record(
                &tx,
                KIND_SETTING,
                "theme",
                &clock,
                &origin,
                false,
                &fingerprint(KIND_SETTING, &theme),
                &theme,
            )
            .unwrap();
            tx.commit().unwrap();
        }

        for (from, to) in [(&a, &hub), (&hub, &b)] {
            // Simulate an older peer that received newer playlists but skipped
            // the Liked Songs choice because it did not enable Settings.
            let (mut ops, _) = from
                .sync_ops_for(&to.sync_vv().unwrap(), &library, 100)
                .unwrap();
            ops.retain(|op| op.key != FAVORITES_KEY);
            assert!(!ops.iter().any(|op| op.kind == KIND_SETTING));
            to.sync_apply_with(&ops, &library, false).unwrap();
            assert_eq!(entry_titles(to, &later), ["fixture:later"]);
            assert!(!to.get_track(&liked.id).unwrap().unwrap().favorite);

            let vv = to.sync_vv().unwrap();
            let (ops, _) = from.sync_ops_for(&vv, &library, 100).unwrap();
            assert_eq!(ops.len(), 1);
            assert_eq!(ops[0].key, FAVORITES_KEY);
            to.sync_apply_with(&ops, &library, false).unwrap();
            assert_eq!(
                to.get_json_preference(FAVORITES_PREFERENCE)
                    .unwrap()
                    .unwrap()[FAVORITES_KEY],
                target
            );
            assert!(to.get_track(&liked.id).unwrap().unwrap().favorite);
            assert!(from
                .sync_ops_for(&to.sync_vv().unwrap(), &library, 100)
                .unwrap()
                .0
                .is_empty());
        }
        let (settings, _) = a
            .sync_ops_for(&BTreeMap::new(), &[CATEGORY_SETTINGS.to_owned()], 100)
            .unwrap();
        let theme = settings.into_iter().find(|op| op.key == "theme").unwrap();
        assert_eq!(
            b.sync_apply_with(&[theme], &library, false)
                .unwrap()
                .rejected,
            1
        );
    }

    #[test]
    fn favorites_hearts_repair_existing_targets_and_follow_entry_only_changes() {
        let (_da, a) = open();
        let (_db, b) = open();
        let pid = playlist_with(&a, &["liked", "removed"]);
        a.set_json_preference(FAVORITES_PREFERENCE, &json!({"favoritesPlaylistId": pid}))
            .unwrap();
        // Stale true snapshots must not resurrect an explicitly removed like.
        a.set_favorite(&track("liked"), true).unwrap();
        a.set_favorite(&track("removed"), true).unwrap();
        settle(&a, &b);
        assert!(b.get_track(&track("liked").id).unwrap().unwrap().favorite);
        // Model an upgraded peer with converged entries and a stale heart cache.
        b.sync_delete_meta("favorites-hearts-v1").unwrap();
        b.set_favorite(&track("liked"), false).unwrap();
        assert_eq!(b.sync_collect().unwrap(), 0);
        assert!(b.get_track(&track("liked").id).unwrap().unwrap().favorite);
        assert_eq!(b.sync_collect().unwrap(), 0);
        let signature = b.sync_meta("favorites-hearts-v1").unwrap().unwrap();
        // A flag-only write is not a membership edit. Unchanged reconciliation
        // must skip the heart updates, rather than overwrite it on every poll.
        b.set_favorite(&track("liked"), false).unwrap();
        let total_changes = || {
            b.lock_connection()
                .unwrap()
                .query_row("SELECT total_changes()", [], |row| row.get::<_, i64>(0))
                .unwrap()
        };
        let before = total_changes();
        b.sync_reconcile_favorites().unwrap();
        assert_eq!(total_changes(), before);
        assert!(!b.get_track(&track("liked").id).unwrap().unwrap().favorite);
        assert_eq!(
            b.sync_meta("favorites-hearts-v1").unwrap().unwrap(),
            signature
        );
        b.set_favorite(&track("liked"), true).unwrap();

        a.remove_from_collection(&pid, &[track("removed").id])
            .unwrap();
        push(&a, &b);
        // Assert immediately after materialization, before b's next collect.
        assert!(!b.get_track(&track("removed").id).unwrap().unwrap().favorite);
        assert!(b.get_track(&track("liked").id).unwrap().unwrap().favorite);
        settle(&b, &a);
        for store in [&a, &b] {
            assert!(
                !store
                    .get_track(&track("removed").id)
                    .unwrap()
                    .unwrap()
                    .favorite
            );
            assert_eq!(entry_titles(store, &pid), ["fixture:liked"]);
            assert_eq!(store.sync_collect().unwrap(), 0);
        }
    }

    #[test]
    fn an_explicit_favorites_choice_does_not_import_previous_likes() {
        let (_da, a) = open();
        let (_db, b) = open();
        let old = playlist_with(&a, &["original"]);
        let new = playlist_with(&a, &[]);
        a.set_json_preference(FAVORITES_PREFERENCE, &json!({"favoritesPlaylistId": old}))
            .unwrap();
        settle(&a, &b);
        a.sync_select_favorites(&json!({"favoritesPlaylistId": new}))
            .unwrap();
        settle(&a, &b);
        assert_eq!(
            b.get_json_preference(FAVORITES_PREFERENCE)
                .unwrap()
                .unwrap()[FAVORITES_KEY],
            new
        );
        assert_eq!(entry_titles(&b, &old), ["fixture:original"]);
        assert!(entry_titles(&b, &new).is_empty());
        for store in [&a, &b] {
            assert!(
                !store
                    .get_track(&track("original").id)
                    .unwrap()
                    .unwrap()
                    .favorite
            );
        }
    }

    #[test]
    fn explicit_root_order_converges_without_syncing_incidental_placements() {
        let (_da, a) = open();
        let (_db, b) = open();
        let first = playlist_with(&a, &["1"]);
        let second = playlist_with(&a, &["2"]);
        let local = playlist_with(&b, &["3"]);
        settle(&a, &b);
        assert!(a.ordered_playlist_roots().unwrap().is_empty());
        let mut hierarchy: burrata_core::playlist_hierarchy::PlaylistHierarchy =
            serde_json::from_value(
                a.get_json_preference(HIERARCHY_PREFERENCE)
                    .unwrap()
                    .unwrap(),
            )
            .unwrap();
        hierarchy.playlists.retain(|p| p.collection_id != local);
        hierarchy
            .playlists
            .iter_mut()
            .find(|p| p.collection_id == second)
            .unwrap()
            .position = 0;
        hierarchy
            .playlists
            .iter_mut()
            .find(|p| p.collection_id == first)
            .unwrap()
            .position = 10;
        let occurrence = b.list_playlist_occurrences(&local).unwrap()[0]
            .occurrence_id
            .clone();
        a.save_playlist_hierarchy(&hierarchy).unwrap();
        settle(&a, &b);
        assert_eq!(
            b.ordered_playlist_roots().unwrap(),
            BTreeSet::from([first.clone(), second])
        );
        assert_eq!(
            b.list_playlist_occurrences(&local).unwrap()[0].occurrence_id,
            occurrence
        );
        let remote = b
            .get_json_preference(HIERARCHY_PREFERENCE)
            .unwrap()
            .unwrap();
        assert_eq!(
            remote["playlists"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["collectionId"] == first)
                .unwrap()["position"],
            10
        );
        assert_eq!(a.sync_collect().unwrap() + b.sync_collect().unwrap(), 0);
    }

    #[test]
    fn playlist_folder_and_section_organization_syncs_with_positions() {
        let (_dd, desktop) = open();
        let (_dp, phone) = open();
        let pid = playlist_with(&desktop, &["1"]);
        let root = uuid::Uuid::new_v4().to_string();
        let child = uuid::Uuid::new_v4().to_string();
        let section = uuid::Uuid::new_v4().to_string();
        let mut hierarchy = desktop
            .get_json_preference(HIERARCHY_PREFERENCE)
            .unwrap()
            .unwrap();
        hierarchy["folders"] = json!([
            {"id":root,"name":"Root","position":2},
            {"id":child,"name":"Child","parentId":root,"position":1},
        ]);
        let placement = &mut hierarchy["playlists"][0];
        placement["folderId"] = json!(child);
        placement["position"] = json!(7);
        placement["sections"] = json!([{"id":section,"name":"Intro","position":3}]);
        desktop
            .set_json_preference(HIERARCHY_PREFERENCE, &hierarchy)
            .unwrap();
        settle(&desktop, &phone);
        let received = phone
            .get_json_preference(HIERARCHY_PREFERENCE)
            .unwrap()
            .unwrap();
        assert_eq!(received["folders"][1]["parentId"], root);
        assert_eq!(received["playlists"][0]["collectionId"], pid);
        assert_eq!(received["playlists"][0]["folderId"], child);
        assert_eq!(received["playlists"][0]["position"], 7);
        assert_eq!(received["playlists"][0]["sections"][0]["id"], section);
        assert!(received["playlists"][0]["occurrences"][0]["id"].is_string());
        assert_eq!(
            phone.sync_collect().unwrap() + desktop.sync_collect().unwrap(),
            0
        );
    }

    fn section_fixture(store: &Store, pid: &str) -> String {
        let section = uuid::Uuid::new_v4().to_string();
        let mut hierarchy =
            read_playlist_hierarchy(&store.lock_read_connection().unwrap()).unwrap();
        let placement = hierarchy
            .playlists
            .iter_mut()
            .find(|p| p.collection_id == pid)
            .unwrap();
        placement
            .sections
            .push(burrata_core::playlist_hierarchy::PlaylistSection {
                id: section.clone(),
                name: "Intro".into(),
                position: 0,
            });
        placement.occurrences[0].section_id = Some(section.clone());
        store.save_playlist_hierarchy(&hierarchy).unwrap();
        section
    }

    fn occurrence_metadata(
        store: &Store,
        pid: &str,
    ) -> Vec<burrata_core::playlist_hierarchy::OccurrenceMetadata> {
        read_playlist_hierarchy(&store.lock_read_connection().unwrap())
            .unwrap()
            .playlists
            .into_iter()
            .find(|p| p.collection_id == pid)
            .unwrap()
            .occurrences
    }

    #[test]
    fn occurrence_section_direct_sync_keeps_duplicate_annotations_and_explicit_unassignment() {
        let (_da, a) = open();
        let (_db, b) = open();
        let pid = playlist_with(&a, &["1", "1"]);
        let section = section_fixture(&a, &pid);
        settle(&a, &b);
        let mut local = read_playlist_hierarchy(&b.lock_read_connection().unwrap()).unwrap();
        let playlist = local
            .playlists
            .iter_mut()
            .find(|p| p.collection_id == pid)
            .unwrap();
        let first = playlist.occurrences[0].id.clone();
        let second = playlist.occurrences[1].id.clone();
        assert_eq!(
            playlist.occurrences[0].section_id.as_deref(),
            Some(section.as_str())
        );
        assert_eq!(playlist.occurrences[1].section_id, None);
        playlist.occurrences[0].note = Some("local first".into());
        playlist.occurrences[0].cue_points = vec![1.25];
        playlist.occurrences[0].playback_range =
            Some(burrata_core::portable_playlist::PlaybackRange {
                start_seconds: 1.0,
                end_seconds: 4.0,
                extensions: Default::default(),
            });
        playlist.occurrences[1].note = Some("local second".into());
        b.save_playlist_hierarchy(&local).unwrap();

        a.move_playlist_occurrence(&pid, 0, 1).unwrap();
        push(&a, &b);
        let remote = occurrence_metadata(&b, &pid);
        assert_eq!(remote[0].id, second);
        assert_eq!(remote[0].note.as_deref(), Some("local second"));
        assert_eq!(remote[0].section_id, None);
        assert_eq!(remote[1].id, first);
        assert_eq!(remote[1].note.as_deref(), Some("local first"));
        assert_eq!(remote[1].cue_points, vec![1.25]);
        assert_eq!(remote[1].playback_range.as_ref().unwrap().end_seconds, 4.0);
        assert_eq!(remote[1].section_id.as_deref(), Some(section.as_str()));

        let mut changed = read_playlist_hierarchy(&a.lock_read_connection().unwrap()).unwrap();
        changed
            .playlists
            .iter_mut()
            .find(|p| p.collection_id == pid)
            .unwrap()
            .occurrences[1]
            .section_id = None;
        a.save_playlist_hierarchy(&changed).unwrap();
        push(&a, &b);
        let remote = occurrence_metadata(&b, &pid);
        assert_eq!(remote[1].section_id, None);
        assert_eq!(remote[1].note.as_deref(), Some("local first"));
        assert_eq!(remote[1].cue_points, vec![1.25]);
        assert_eq!(b.sync_collect().unwrap(), 0);
    }

    #[test]
    fn occurrence_section_hub_relay_holds_assignments_until_entries_and_layout_arrive() {
        let (_da, a) = open();
        let (_dh, hub) = open();
        let (_db, b) = open();
        let pid = playlist_with(&a, &["1", "1"]);
        let section = section_fixture(&a, &pid);
        a.sync_collect().unwrap();
        let (ops, _) = a
            .sync_ops_for(&hub.sync_vv().unwrap(), &all(), 100_000)
            .unwrap();
        let (assignments, structural): (Vec<_>, Vec<_>) = ops
            .into_iter()
            .partition(|op| op.kind == KIND_PLAYLIST_SECTION_ASSIGNMENT);
        assert_eq!(assignments.len(), 1);
        hub.sync_apply(&assignments, &all()).unwrap();
        assert_eq!(hub.sync_collect().unwrap(), 0);
        let (relayed, _) = hub
            .sync_ops_for(&b.sync_vv().unwrap(), &all(), 100_000)
            .unwrap();
        let mut expected = assignments;
        assert_eq!(relayed.len(), 1);
        assert_eq!(
            relayed[0].delivery.as_ref().unwrap().0,
            hub.sync_device_id().unwrap()
        );
        expected[0].delivery = relayed[0].delivery.clone();
        assert_eq!(relayed, expected);
        b.sync_apply(&relayed, &all()).unwrap();
        assert_eq!(b.sync_collect().unwrap(), 0);
        let (layout, other): (Vec<_>, Vec<_>) = structural
            .into_iter()
            .partition(|op| op.kind == KIND_PLAYLIST_ORGANIZATION);
        hub.sync_apply(&other, &all()).unwrap();
        assert_eq!(occurrence_metadata(&hub, &pid)[0].section_id, None);
        hub.sync_apply(&layout, &all()).unwrap();
        let (relayed, _) = hub
            .sync_ops_for(&b.sync_vv().unwrap(), &all(), 100_000)
            .unwrap();
        let (layout, other): (Vec<_>, Vec<_>) = relayed
            .into_iter()
            .partition(|op| op.kind == KIND_PLAYLIST_ORGANIZATION);
        assert_eq!(layout.len(), 1);
        b.sync_apply(&layout, &all()).unwrap();
        assert!(occurrence_metadata(&b, &pid).is_empty());
        b.sync_apply(&other, &all()).unwrap();
        for store in [&hub, &b] {
            let rows = occurrence_metadata(store, &pid);
            assert_eq!(rows[0].section_id.as_deref(), Some(section.as_str()));
            assert_eq!(rows[1].section_id, None);
            assert_eq!(store.sync_collect().unwrap(), 0);
        }
    }

    #[test]
    fn legacy_section_assignments_seed_once_without_exporting_default_nulls() {
        let (_da, a) = open();
        let (_db, b) = open();
        let pid = playlist_with(&a, &["1", "1"]);
        let section = uuid::Uuid::new_v4().to_string();
        let mut hierarchy = a
            .get_json_preference(HIERARCHY_PREFERENCE)
            .unwrap()
            .unwrap();
        hierarchy["playlists"][0]["sections"] =
            json!([{"id":section,"name":"Legacy","position":0}]);
        hierarchy["playlists"][0]["occurrences"][1]["sectionId"] = json!(section);
        a.set_json_preference(HIERARCHY_PREFERENCE, &hierarchy)
            .unwrap();
        a.sync_collect().unwrap();
        let (ops, _) = a
            .sync_ops_for(&b.sync_vv().unwrap(), &all(), 100_000)
            .unwrap();
        let records: Vec<_> = ops
            .iter()
            .filter(|op| op.kind == KIND_PLAYLIST_SECTION_ASSIGNMENT)
            .collect();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].payload, json!({"sectionId":section}));
        assert_eq!(a.sync_collect().unwrap(), 0);
        b.sync_apply(&ops, &all()).unwrap();
        assert_eq!(occurrence_metadata(&b, &pid)[0].section_id, None);
        assert_eq!(
            occurrence_metadata(&b, &pid)[1].section_id.as_deref(),
            Some(section.as_str())
        );
        assert_eq!(b.sync_collect().unwrap(), 0);
    }

    #[test]
    fn portable_section_edits_publish_after_legacy_seed() {
        let (_da, a) = open();
        let (_db, b) = open();
        let pid = playlist_with(&a, &["1", "1"]);
        settle(&a, &b);
        let tracks = [track("1"), track("1")];
        let sections = [burrata_core::portable_playlist::NamedItem {
            id: "s1".into(),
            name: "Portable".into(),
            extensions: Default::default(),
        }];
        a.replace_playlist_entries_with_portable_sections(
            &pid,
            &tracks,
            &sections,
            &[None, Some("s1".into())],
        )
        .unwrap();
        push(&a, &b);
        assert_eq!(occurrence_metadata(&b, &pid)[0].section_id, None);
        assert!(occurrence_metadata(&b, &pid)[1].section_id.is_some());
        a.replace_playlist_entries_with_portable_sections(&pid, &tracks, &sections, &[None, None])
            .unwrap();
        push(&a, &b);
        assert_eq!(occurrence_metadata(&b, &pid)[1].section_id, None);
        assert_eq!(b.sync_collect().unwrap(), 0);
    }

    fn warm_saved_track_collection(store: &Store) {
        for _ in 0..4 {
            store.sync_collect().unwrap();
        }
        let stamp = store.sync_saved_track_stamp().unwrap();
        assert_eq!(*store.sync_saved_tracks_clean.lock().unwrap(), Some(stamp));
    }

    #[test]
    fn sync_collect_idle_saved_tracks_skips_projection_but_collects_preferences() {
        let (_dir, store) = open();
        store.save_library_tracks(&[track("idle")]).unwrap();
        warm_saved_track_collection(&store);
        let before = store.sync_saved_track_stamp().unwrap();
        store
            .sync_peer_activate("idle-peer", "Peer", &all(), "initiator")
            .unwrap();
        store
            .sync_peer_progress("idle-peer", None, 0, None)
            .unwrap();
        store
            .set_json_preference(
                "radioStations.v1",
                &json!([{"id":"idle-radio","name":"Radio"}]),
            )
            .unwrap();
        assert_eq!(before, store.sync_saved_track_stamp().unwrap());
        let snapshot = store.sync_snapshot(true, false, false).unwrap();
        assert!(!snapshot.kinds.contains(KIND_SAVED_TRACK));
        assert!(!snapshot
            .records
            .keys()
            .any(|(kind, _)| kind == KIND_SAVED_TRACK));
        assert!(store.sync_collect().unwrap() > 0);
        assert!(store
            .sync_record(KIND_RADIO, "idle-radio")
            .unwrap()
            .is_some());
        assert_eq!(*store.sync_saved_tracks_clean.lock().unwrap(), Some(before));
        let history = Arc::new(Words(std::sync::Mutex::new(BTreeMap::new())));
        store.register_sync_domain(history.clone()).unwrap();
        history
            .0
            .lock()
            .unwrap()
            .insert("idle-play".into(), json!({"title":"Played elsewhere"}));
        assert!(store.sync_collect().unwrap() > 0);
        assert!(store
            .sync_record(KIND_HISTORY, "idle-play")
            .unwrap()
            .is_some());
        assert_eq!(before, store.sync_saved_track_stamp().unwrap());
    }

    #[test]
    fn sync_collect_idle_saved_tracks_observes_same_connection_and_external_edits() {
        let (dir, store) = open();
        let song = track("idle-edit");
        store
            .save_library_tracks(std::slice::from_ref(&song))
            .unwrap();
        warm_saved_track_collection(&store);
        let before = store.sync_saved_track_stamp().unwrap();
        store
            .lock_connection()
            .unwrap()
            .execute(
                "UPDATE recordings SET manual_metadata=?1 WHERE id=?2",
                params![json!({"title":"Local edit"}).to_string(), song.id],
            )
            .unwrap();
        assert_ne!(before, store.sync_saved_track_stamp().unwrap());
        // Saved-track identity deliberately excludes metadata: invalidation must
        // recheck it without inventing an operation for a display-only edit.
        assert_eq!(store.sync_collect().unwrap(), 0);
        let deleted = || {
            store
                .lock_connection()
                .unwrap()
                .query_row(
                    "SELECT deleted FROM sync_records WHERE kind=?1 AND key=?2",
                    params![KIND_SAVED_TRACK, song.id],
                    |r| r.get::<_, bool>(0),
                )
                .unwrap()
        };
        // Removal and re-addition really change membership. Check both directions
        // after warming the skip path, not merely a revision counter increment.
        for in_library in [0, 1] {
            warm_saved_track_collection(&store);
            let before = store.sync_saved_track_stamp().unwrap();
            store
                .lock_connection()
                .unwrap()
                .execute(
                    "UPDATE catalog_listings SET in_library=?1 WHERE id=?2",
                    params![in_library, song.id],
                )
                .unwrap();
            assert_ne!(before, store.sync_saved_track_stamp().unwrap());
            assert!(store.sync_collect().unwrap() > 0);
            assert_eq!(deleted(), in_library == 0);
        }
        let external = Connection::open(dir.path().join("l.sqlite")).unwrap();
        for in_library in [0, 1] {
            warm_saved_track_collection(&store);
            let before = store.sync_saved_track_stamp().unwrap();
            external
                .execute(
                    "UPDATE catalog_listings SET in_library=?1 WHERE id=?2",
                    params![in_library, song.id],
                )
                .unwrap();
            assert_ne!(before, store.sync_saved_track_stamp().unwrap());
            assert!(store.sync_collect().unwrap() > 0);
            assert_eq!(deleted(), in_library == 0);
        }
    }

    #[test]
    fn sync_collect_idle_saved_tracks_invalidates_restore_and_record_removal() {
        let (_dir, store) = open();
        store.save_library_tracks(&[track("idle-restore")]).unwrap();
        warm_saved_track_collection(&store);
        let permit = store.try_restore_permit().unwrap();
        store.with_restore_connection(&permit, |_| Ok(())).unwrap();
        assert!(store.sync_saved_tracks_clean.lock().unwrap().is_none());
        drop(permit);
        warm_saved_track_collection(&store);
        let before = store.sync_saved_track_stamp().unwrap();
        store
            .lock_connection()
            .unwrap()
            .execute("DELETE FROM sync_records WHERE kind=?1", [KIND_SAVED_TRACK])
            .unwrap();
        assert_ne!(before, store.sync_saved_track_stamp().unwrap());
        assert!(store.sync_collect().unwrap() > 0);
    }

    #[test]
    fn saved_entity_caches_are_read_only_for_changed_saves() {
        let (_dir, store) = open();
        for n in 0..3 {
            let id = format!("artist:{n}");
            let record = json!({"kind":"artist","save":{},"explicit":1,"entity":{"cache":n}});
            store.apply_saved_entity(&id, false, &record).unwrap();
        }
        store.sync_collect().unwrap();
        let key = (KIND_SAVED_ENTITY.to_owned(), "artist:1".to_owned());
        let published = store.sync_record(KIND_SAVED_ENTITY, "artist:1").unwrap();
        assert_eq!(published.unwrap().1["entity"], json!({"cache":1}));
        let snapshot = store.sync_snapshot(true, true, true).unwrap();
        assert!(snapshot.records[&key].get("entity").is_none());
        ENTITY_READS.set(0);
        for _ in 0..10 {
            assert_eq!(store.sync_collect().unwrap(), 0);
        }
        assert_eq!(ENTITY_READS.get(), 0);
        store
            .lock_connection()
            .unwrap()
            .execute(
                "UPDATE library_entity_saves SET explicit_saved=0 WHERE id='artist:1'",
                [],
            )
            .unwrap();
        assert_eq!(store.sync_collect().unwrap(), 1);
        // Once for the size check and once for the write.
        assert_eq!(ENTITY_READS.get(), 2);
        let (_, record) = store
            .sync_record(KIND_SAVED_ENTITY, "artist:1")
            .unwrap()
            .unwrap();
        assert_eq!(
            record,
            json!({"kind":"artist","save":{},"explicit":0,"entity":{"cache":1}})
        );
    }

    #[test]
    fn track_metadata_is_read_only_for_changed_records() {
        let (_dir, store) = open();
        store
            .save_library_tracks(&[track("a"), track("b")])
            .unwrap();
        let first = playlist_with(&store, &["a", "b", "c"]);
        playlist_with(&store, &["a", "b", "c"]);
        store.sync_collect().unwrap();
        store.sync_collect().unwrap();
        let snapshot = store.sync_snapshot(false, false, false).unwrap();
        for kind in [KIND_SAVED_TRACK, KIND_ENTRY] {
            let mut records = snapshot
                .records
                .iter()
                .filter(|((k, _), _)| k == kind)
                .peekable();
            assert!(records.peek().is_some());
            assert!(records.all(|(_, payload)| payload.get("track").is_none()));
        }
        // A full comparison of an unchanged library reads no metadata.
        let compare_again = || {
            *store.sync_saved_tracks_clean.lock().unwrap() = None;
            store
                .sync_playlist_entries_clean
                .lock()
                .unwrap()
                .invalidate();
        };
        TRACK_READS.set(0);
        compare_again();
        assert_eq!(store.sync_collect().unwrap(), 0);
        assert_eq!(TRACK_READS.get(), 0);
        // One moved entry: its metadata, once for the size check and once to write.
        store.move_playlist_occurrence(&first, 0, 1).unwrap();
        assert_eq!(store.sync_collect().unwrap(), 1);
        assert_eq!(TRACK_READS.get(), 2);
        for row in store.list_playlist_occurrences(&first).unwrap() {
            let key = format!("{first}/{}", row.occurrence_id);
            let (_, payload) = store.sync_record(KIND_ENTRY, &key).unwrap().unwrap();
            assert_eq!(payload["trackId"], payload["track"]["id"]);
            assert!(payload["track"]["title"].is_string());
            assert!(payload["pos"].is_string());
        }
        let (_, saved) = store
            .sync_record(KIND_SAVED_TRACK, &track("a").id)
            .unwrap()
            .unwrap();
        assert_eq!(saved["track"]["title"], track("a").title);
    }

    #[test]
    fn mapped_occurrences_are_found_by_index() {
        let (_dir, store) = open();
        let conn = store.lock_connection().unwrap();
        let plan: Vec<String> = conn
            .prepare(
                "EXPLAIN QUERY PLAN SELECT occurrence_id FROM sync_entry_ids
                 WHERE playlist_id=?1 AND entry_id=?2",
            )
            .unwrap()
            .query_map(["p", "e"], |row| row.get(3))
            .unwrap()
            .map(|row| row.unwrap())
            .collect();
        assert!(
            plan.iter()
                .any(|step| step.contains("sync_entry_ids_shared")),
            "{plan:?}"
        );
    }

    #[test]
    fn move_evidence_is_used_up_by_one_comparison() {
        let (_dir, store) = open();
        let pid = playlist_with(&store, &["A", "B", "C"]);
        store.sync_collect().unwrap();
        let marks = || -> i64 {
            store
                .lock_connection()
                .unwrap()
                .query_row("SELECT count(*) FROM sync_moved_entries", [], |row| {
                    row.get(0)
                })
                .unwrap()
        };
        store.move_playlist_occurrence(&pid, 1, 0).unwrap();
        store.move_playlist_occurrence(&pid, 0, 1).unwrap();
        assert_eq!(marks(), 1);
        store.sync_collect().unwrap();
        assert_eq!(marks(), 0);
        assert_eq!(store.sync_collect().unwrap(), 0);
        store.move_playlist_occurrence(&pid, 2, 0).unwrap();
        assert_eq!(store.sync_collect().unwrap(), 1);
        assert_eq!(marks(), 0);
    }

    #[test]
    fn a_move_too_large_to_publish_keeps_its_evidence() {
        let (_dir, store) = open();
        let pid = playlist_with(&store, &["A", "B", "C"]);
        store.sync_collect().unwrap();
        let marks = || -> i64 {
            store
                .lock_connection()
                .unwrap()
                .query_row("SELECT count(*) FROM sync_moved_entries", [], |row| {
                    row.get(0)
                })
                .unwrap()
        };
        store.move_playlist_occurrence(&pid, 2, 0).unwrap();
        let mut big = track("C");
        big.title = "x".repeat(MAX_PAYLOAD_BYTES);
        store.save_library_tracks(&[big]).unwrap();
        assert!(store.sync_collect().is_err());
        assert_eq!(marks(), 1);
        store.save_library_tracks(&[track("C")]).unwrap();
        store.sync_collect().unwrap();
        assert_eq!(marks(), 0);
    }

    #[test]
    fn a_move_never_revives_a_concurrently_deleted_entry() {
        let ids = ["A", "B", "C"];
        for from in 0..3 {
            for to in (0..3).filter(|to| *to != from) {
                for gone in (0..3).filter(|gone| *gone != from) {
                    for move_last in [false, true] {
                        let (_da, a) = open();
                        let (_db, b) = open();
                        let pid = playlist_with(&a, &ids);
                        settle(&a, &b);
                        let remove = || {
                            let entry = b.list_playlist_occurrences(&pid).unwrap()[gone]
                                .occurrence_id
                                .clone();
                            b.remove_playlist_occurrences(&pid, &[entry]).unwrap();
                            b.sync_collect().unwrap();
                        };
                        let shift = || {
                            a.move_playlist_occurrence(&pid, from, to).unwrap();
                            assert_eq!(a.sync_collect().unwrap(), 1);
                        };
                        if move_last {
                            remove();
                            shift();
                        } else {
                            shift();
                            remove();
                        }
                        settle(&a, &b);
                        let mut expected = ids.to_vec();
                        let moved = expected.remove(from);
                        expected.insert(to, moved);
                        expected.retain(|id| *id != ids[gone]);
                        let expected: Vec<_> =
                            expected.iter().map(|id| format!("fixture:{id}")).collect();
                        for store in [&a, &b] {
                            assert_eq!(
                                entry_titles(store, &pid),
                                expected,
                                "{from}->{to} without {gone}, move last {move_last}"
                            );
                        }
                    }
                }
            }
        }
    }

    /// A file only this device has: it keeps the song here and nothing about it syncs back.
    fn hold_by_local_file(store: &Store) {
        store
            .lock_connection()
            .unwrap()
            .execute(
                "INSERT INTO local_assets(id,recording_id,path,hash,payload)
                 VALUES('held-file','fixture:held','/music/held.flac','fixture-hash','{}')",
                [],
            )
            .unwrap();
    }

    fn release_local_file(store: &Store) {
        store
            .lock_connection()
            .unwrap()
            .execute("DELETE FROM local_assets WHERE id='held-file'", [])
            .unwrap();
    }

    /// (deleted, fingerprint) of the song's record.
    fn held_record(store: &Store) -> (bool, String) {
        store
            .lock_connection()
            .unwrap()
            .query_row(
                "SELECT deleted<>0,fp FROM sync_records WHERE kind='saved_track' AND key='fixture:held'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap()
    }

    /// The removal arrived and is waiting for the last use to end.
    fn assert_held(store: &Store) {
        let (deleted, fp) = held_record(store);
        assert!(deleted && fp != "compacted");
        let waiting: bool = store
            .lock_connection()
            .unwrap()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sync_projection
                 WHERE kind='saved_track' AND key='fixture:held' AND fp<>'')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(waiting);
    }

    #[test]
    fn an_expired_held_removal_cannot_be_restored_but_still_applies() {
        let (_da, a) = open();
        let (_db, b) = open();
        let has = |s: &Store| s.recording_is_in_library("fixture:held").unwrap();
        a.save_library_tracks(&[track("held")]).unwrap();
        settle(&a, &b);
        hold_by_local_file(&b);
        a.lock_connection()
            .unwrap()
            .execute(
                "UPDATE catalog_listings SET in_library=0 WHERE id='fixture:held'",
                [],
            )
            .unwrap();
        settle(&a, &b);
        assert!(has(&b));
        assert_held(&b);
        assert_eq!(b.sync_trash().unwrap().len(), 1);
        // Age the tombstone. A new clock drops the projection, so put that back.
        b.lock_connection()
            .unwrap()
            .execute_batch(&format!(
                "CREATE TEMP TABLE held AS SELECT * FROM sync_projection;
                 UPDATE sync_records SET hlc='{}' WHERE kind='saved_track' AND key='fixture:held';
                 INSERT OR REPLACE INTO sync_projection SELECT * FROM held;",
                format_hlc(1, 0, "old")
            ))
            .unwrap();
        assert!(b.sync_trash().unwrap().is_empty());
        assert!(b.sync_restore(KIND_SAVED_TRACK, "fixture:held").is_err());
        release_local_file(&b);
        b.sync_collect().unwrap();
        assert!(!has(&b));
    }

    #[test]
    fn a_held_removal_survives_compaction() {
        let (_da, a) = open();
        let (_db, b) = open();
        let has = |s: &Store| s.recording_is_in_library("fixture:held").unwrap();
        a.save_library_tracks(&[track("held")]).unwrap();
        settle(&a, &b);
        hold_by_local_file(&b);
        a.lock_connection()
            .unwrap()
            .execute(
                "UPDATE catalog_listings SET in_library=0 WHERE id='fixture:held'",
                [],
            )
            .unwrap();
        b.sync_peer_activate("a", "A", &all(), "initiator").unwrap();
        settle(&a, &b);
        assert!(has(&b));
        assert_held(&b);
        // A has acknowledged the deletion: only the hold keeps it from compaction.
        b.sync_peer_progress("a", Some(&a.sync_vv().unwrap()), 0, None)
            .unwrap();
        b.sync_compact_at(i64::MAX).unwrap();
        assert_held(&b);
        release_local_file(&b);
        b.sync_collect().unwrap();
        assert!(!has(&b));
        // No longer held: the same acknowledgement now lets it be compacted.
        assert!(b.sync_compact_at(i64::MAX).unwrap() >= 1);
        assert_eq!(held_record(&b).1, "compacted");
    }

    #[test]
    fn a_held_removal_applies_once_the_last_use_is_gone() {
        let (_da, a) = open();
        let (_db, b) = open();
        let has =
            |s: &Store, id: &str| s.recording_is_in_library(&format!("fixture:{id}")).unwrap();
        let unsave = |s: &Store, id: &str| {
            s.lock_connection()
                .unwrap()
                .execute(
                    "UPDATE catalog_listings SET in_library=0 WHERE id=?1",
                    [format!("fixture:{id}")],
                )
                .unwrap();
        };
        a.save_library_tracks(&[track("page"), track("later")])
            .unwrap();
        let pid = a.create_collection("Keep").unwrap().id;
        a.replace_playlist_entries(&pid, &[track("page")]).unwrap();
        settle(&a, &b);
        // Both removals arrive together; the track leaves as the entry does.
        a.replace_playlist_entries(&pid, &[]).unwrap();
        unsave(&a, "page");
        settle(&a, &b);
        assert!(!has(&a, "page") && !has(&b, "page"));
        // Held by a playlist only the receiver has, then released there.
        let local = b.create_collection("Local").unwrap().id;
        b.replace_playlist_entries(&local, &[track("later")])
            .unwrap();
        unsave(&a, "later");
        push(&a, &b);
        assert!(has(&b, "later"));
        b.replace_playlist_entries(&local, &[]).unwrap();
        settle(&a, &b);
        assert!(!has(&a, "later") && !has(&b, "later"));
    }

    #[test]
    fn what_is_removed_during_a_collection_is_not_published() {
        let (_dir, store) = open();
        let store = Arc::new(store);
        store.save_library_tracks(&[track("gone")]).unwrap();
        let pid = playlist_with(&store, &["listed"]);
        let occurrence = store.list_playlist_occurrences(&pid).unwrap()[0]
            .occurrence_id
            .clone();
        let entry = format!("{pid}/{occurrence}");
        let (inner, playlist) = (store.clone(), pid.clone());
        AFTER_SNAPSHOT.set(Some(Box::new(move || {
            inner
                .lock_connection()
                .unwrap()
                .execute(
                    "UPDATE catalog_listings SET in_library=0 WHERE id='fixture:gone'",
                    [],
                )
                .unwrap();
            inner
                .remove_playlist_occurrences(&playlist, &[occurrence])
                .unwrap();
        })));
        store.sync_collect().unwrap();
        assert!(store
            .sync_record(KIND_SAVED_TRACK, "fixture:gone")
            .unwrap()
            .is_none());
        assert!(store.sync_record(KIND_ENTRY, &entry).unwrap().is_none());
    }

    fn warm_playlist_entry_collection(store: &Store) -> PlaylistEntryStamp {
        for _ in 0..3 {
            store.sync_collect().unwrap();
        }
        let stamp = store.sync_playlist_entry_stamp().unwrap();
        assert_eq!(
            store.sync_playlist_entries_clean.lock().unwrap().clean,
            Some(stamp)
        );
        stamp
    }

    #[test]
    fn idle_playlist_entry_snapshot_rechecks_local_raw_and_external_changes() {
        let (dir, store) = open();
        let playlist = playlist_with(&store, &["first", "second"]);
        let original = store.list_playlist_occurrences(&playlist).unwrap();
        let first = format!("{playlist}/{}", original[0].occurrence_id);
        let stamp = warm_playlist_entry_collection(&store);
        assert_eq!(store.sync_collect().unwrap(), 0);
        let skipped = store.sync_snapshot(true, true, false).unwrap();
        assert!(!skipped.kinds.contains(KIND_ENTRY));
        assert!(skipped
            .records
            .contains_key(&(KIND_PLAYLIST.into(), playlist.clone())));
        assert_eq!(store.sync_playlist_entry_stamp().unwrap(), stamp);

        store.move_playlist_occurrence(&playlist, 0, 1).unwrap();
        assert_ne!(store.sync_playlist_entry_stamp().unwrap(), stamp);
        assert!(store.sync_collect().unwrap() > 0);
        let stamp = warm_playlist_entry_collection(&store);

        let external = Connection::open(dir.path().join("l.sqlite")).unwrap();
        external
            .execute(
                "UPDATE recordings SET manual_metadata=?1 WHERE id=?2",
                params![
                    json!({"title":"External fixture edit"}).to_string(),
                    original[0].listing_id
                ],
            )
            .unwrap();
        assert_ne!(store.sync_playlist_entry_stamp().unwrap(), stamp);
        // Entry metadata by itself does not manufacture a new ordering op.
        assert_eq!(store.sync_collect().unwrap(), 0);
        let stamp = warm_playlist_entry_collection(&store);
        store
            .lock_connection()
            .unwrap()
            .execute(
                "DELETE FROM sync_records WHERE kind=?1 AND key=?2",
                params![KIND_ENTRY, first],
            )
            .unwrap();
        assert_ne!(store.sync_playlist_entry_stamp().unwrap(), stamp);
        assert!(store.sync_collect().unwrap() > 0);
        assert!(store.sync_record(KIND_ENTRY, &first).unwrap().is_some());

        let stamp = warm_playlist_entry_collection(&store);
        store
            .set_json_preference(
                "radioStations.v1",
                &json!([{"id":"fixture-radio","name":"Still collected"}]),
            )
            .unwrap();
        assert_eq!(store.sync_playlist_entry_stamp().unwrap(), stamp);
        assert!(store.sync_collect().unwrap() > 0);
        let stamp = warm_playlist_entry_collection(&store);

        store.delete_collection(&playlist).unwrap();
        assert_ne!(store.sync_playlist_entry_stamp().unwrap(), stamp);
        assert!(store.sync_collect().unwrap() > 0);
        assert_eq!(
            store
                .lock_connection()
                .unwrap()
                .query_row(
                    "SELECT deleted FROM sync_records WHERE kind=?1 AND key=?2",
                    params![KIND_ENTRY, first],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            1
        );
    }

    #[test]
    fn idle_playlist_entry_snapshot_respects_held_entries_until_retry_or_release() {
        let (_dir, source) = open();
        let (_dr, receiver) = open();
        let playlist = playlist_with(&source, &["held"]);
        source.sync_collect().unwrap();
        let entry = source
            .sync_ops_for(&BTreeMap::new(), &all(), 100)
            .unwrap()
            .0
            .into_iter()
            .find(|op| op.kind == KIND_ENTRY)
            .unwrap();

        let stamp = warm_playlist_entry_collection(&receiver);
        assert_eq!(
            receiver
                .sync_apply(&[entry.clone()], &all())
                .unwrap()
                .applied,
            1
        );
        assert_ne!(receiver.sync_playlist_entry_stamp().unwrap(), stamp);
        let stamp = warm_playlist_entry_collection(&receiver);
        assert!(receiver
            .sync_record(KIND_ENTRY, &entry.key)
            .unwrap()
            .is_some());

        receiver
            .sync_delete_meta(&format!("unmat:entries|{playlist}"))
            .unwrap();
        assert_ne!(receiver.sync_playlist_entry_stamp().unwrap(), stamp);
        assert_eq!(receiver.sync_collect().unwrap(), 1);
        assert_eq!(
            receiver
                .lock_connection()
                .unwrap()
                .query_row(
                    "SELECT deleted FROM sync_records WHERE kind=?1 AND key=?2",
                    params![KIND_ENTRY, entry.key],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            1
        );

        let stamp = warm_playlist_entry_collection(&receiver);
        let permit = receiver.try_restore_permit().unwrap();
        receiver
            .with_restore_connection(&permit, |_| Ok(()))
            .unwrap();
        assert_ne!(receiver.sync_playlist_entry_stamp().unwrap(), stamp);
        assert!(receiver
            .sync_playlist_entries_clean
            .lock()
            .unwrap()
            .clean
            .is_none());
    }

    #[test]
    fn sync_collect_reads_track_metadata_without_touching_assets_or_rewriting_occurrence_ids() {
        let (_dir, store) = open();
        let legacy = store.create_collection("Membership only").unwrap().id;
        let song = track("same");
        store
            .add_to_collection(&legacy, std::slice::from_ref(&song))
            .unwrap();
        let ordered = playlist_with(&store, &["same", "same"]);
        let original = store.list_playlist_occurrences(&ordered).unwrap();
        {
            let conn = store.lock_connection().unwrap();
            conn.execute(
                "UPDATE recordings SET manual_metadata=?1 WHERE id=?2",
                params![json!({"title":"Edited title"}).to_string(), song.id],
            )
            .unwrap();
            // Any attempt to use playback hydration will fail because its asset
            // table is intentionally unavailable to this collection fixture.
            conn.execute_batch("ALTER TABLE local_assets RENAME TO fixture_assets")
                .unwrap();
            let mapped = &original[0].occurrence_id;
            conn.execute(
                "INSERT INTO sync_entry_ids(playlist_id,occurrence_id,entry_id) VALUES(?1,?2,?3)",
                params![ordered, mapped, "mapped-by-an-older-peer"],
            )
            .unwrap();
        }
        store.sync_collect().unwrap();
        let legacy_rows = store.list_playlist_occurrences(&legacy).unwrap();
        assert_eq!(legacy_rows.len(), 1);
        for key in [
            format!("{legacy}/{}", legacy_rows[0].occurrence_id),
            format!("{ordered}/mapped-by-an-older-peer"),
            format!("{ordered}/{}", original[1].occurrence_id),
        ] {
            let (_, payload) = store.sync_record(KIND_ENTRY, &key).unwrap().unwrap();
            assert_eq!(payload["track"]["title"], "Edited title");
            assert!(payload["track"]["localPath"].is_null());
        }
        assert_eq!(
            store
                .sync_record(KIND_SAVED_TRACK, &song.id)
                .unwrap()
                .unwrap()
                .1["track"]["title"],
            "Edited title"
        );
        assert_eq!(store.sync_collect().unwrap(), 0);
    }

    #[test]
    fn playlists_sync_with_order_and_names() {
        let (_da, a) = open();
        let (_db, b) = open();
        let pid = playlist_with(&a, &["1", "2", "3"]);
        settle(&a, &b);
        assert_eq!(
            entry_titles(&b, &pid),
            ["fixture:1", "fixture:2", "fixture:3"]
        );
        assert_eq!(b.list_collections().unwrap()[0].name, "Mix");
        a.rename_collection(&pid, "Renamed").unwrap();
        settle(&a, &b);
        assert_eq!(b.list_collections().unwrap()[0].name, "Renamed");
        a.delete_collection(&pid).unwrap();
        settle(&a, &b);
        assert!(b.list_collections().unwrap().is_empty());
    }

    /// Capture a playlist of these songs, one that is there more than once included.
    fn capture(store: &Store, ids: &[&str], complete: bool) -> String {
        let snapshot: BrowserSnapshot = serde_json::from_value(json!({
            "schemaVersion": 1, "provider": "fixture", "kind": "playlist",
            "title": "Captured", "sourceUrl": "https://example.test/playlist",
            "capturedAt": "2026-12-26T00:00:00Z", "complete": complete,
            "expectedTotal": ids.len() + usize::from(!complete),
            "entries": ids.iter().enumerate().map(|(index, id)| json!({
                "providerId": id, "artist": "Artist", "title": format!("Song {id}"),
                "position": index + 1, "rank": index + 1
            })).collect::<Vec<_>>()
        }))
        .unwrap();
        let mut tracks = Vec::<Track>::new();
        for (index, id) in ids.iter().enumerate() {
            if let Some(known) = tracks.iter_mut().find(|known| known.provider_id == *id) {
                known.provenance["occurrencePositions"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!(index + 1));
                continue;
            }
            tracks.push(Track {
                provenance: json!({
                    "sourceKind": "playlist", "playlistPosition": index + 1,
                    "occurrencePositions": [index + 1]
                }),
                ..track(id)
            });
        }
        store
            .import_browser_chart(
                &Chart {
                    id: uuid::Uuid::new_v4().to_string(),
                    provider: snapshot.provider.clone(),
                    title: snapshot.title.clone(),
                    source_url: snapshot.source_url.clone(),
                    fetched_at: snapshot.captured_at.clone(),
                    tracks,
                    stale: false,
                    warning: None,
                },
                &snapshot,
            )
            .unwrap()
            .collection_id
    }

    fn songs(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| format!("fixture:{id}")).collect()
    }

    fn reopened(dir: &tempfile::TempDir, store: Store) -> Store {
        drop(store);
        Store::open(
            &dir.path().join("l.sqlite"),
            Arc::new(crate::hooks::NoopStoreHooks),
        )
        .unwrap()
    }

    /// Give the only entry of this song a section and a note.
    fn annotate(store: &Store, pid: &str, id: &str, note: &str) -> String {
        let occurrence = store
            .list_playlist_occurrences(pid)
            .unwrap()
            .into_iter()
            .find(|row| row.listing_id == format!("fixture:{id}"))
            .unwrap()
            .occurrence_id;
        let mut hierarchy = store
            .get_json_preference("playlistHierarchy.v1")
            .unwrap()
            .unwrap();
        let section = uuid::Uuid::new_v4().to_string();
        let playlist = hierarchy["playlists"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|playlist| playlist["collectionId"] == json!(pid))
            .unwrap();
        playlist["sections"] = json!([{"id": section, "name": "Part", "position": 0}]);
        for entry in playlist["occurrences"].as_array_mut().unwrap() {
            if entry["id"] == json!(occurrence) {
                entry["sectionId"] = json!(section);
                entry["note"] = json!(note);
            }
        }
        store
            .set_json_preference("playlistHierarchy.v1", &hierarchy)
            .unwrap();
        occurrence
    }

    fn annotation(store: &Store, pid: &str, occurrence: &str) -> Value {
        let hierarchy = store
            .get_json_preference("playlistHierarchy.v1")
            .unwrap()
            .unwrap();
        hierarchy["playlists"]
            .as_array()
            .unwrap()
            .iter()
            .find(|playlist| playlist["collectionId"] == json!(pid))
            .unwrap()["occurrences"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["id"] == json!(occurrence))
            .cloned()
            .unwrap_or_default()
    }

    #[test]
    fn undo_recovers_a_phone_addition_and_its_annotations() {
        let (dir, desktop) = open();
        let (_other, phone) = open();
        let pid = capture(&desktop, &["1", "2"], true);
        desktop.ensure_playlist_occurrence_ids(&pid).unwrap();
        settle(&desktop, &phone);
        phone.append_playlist_entries(&pid, &[track("9")]).unwrap();
        let peer = annotate(&phone, &pid, "9", "phone");
        settle(&desktop, &phone);
        let id = annotate(&desktop, &pid, "9", "desktop");
        let metadata = annotation(&desktop, &pid, &id);
        let ids = std::slice::from_ref(&id);
        desktop.remove_playlist_occurrences(&pid, ids).unwrap();
        assert_eq!(entry_titles(&desktop, &pid), songs(&["1", "2"]));
        assert!(desktop
            .restore_captured_songs(&pid, Some(&[id.clone(), "missing".into()]), false)
            .is_err());
        assert_eq!(entry_titles(&desktop, &pid), songs(&["1", "2"]));
        capture(&desktop, &["1", "2"], true);
        let desktop = reopened(&dir, desktop);
        desktop
            .restore_captured_songs(&pid, Some(ids), false)
            .unwrap();
        assert_eq!(annotation(&desktop, &pid, &id), metadata);
        // Simulate a lost reply after commit, then retry the same batch.
        let retry = desktop
            .restore_captured_songs(&pid, Some(ids), false)
            .unwrap();
        assert_eq!(retry.track_count, 3);
        assert_eq!(entry_titles(&desktop, &pid), songs(&["1", "2", "9"]));
        assert_eq!(annotation(&desktop, &pid, &id), metadata);
        capture(&desktop, &["1", "2", "3"], true);
        let desktop = reopened(&dir, desktop);
        settle(&desktop, &phone);
        for store in [&desktop, &phone] {
            assert_eq!(entry_titles(store, &pid), songs(&["1", "2", "9", "3"]));
        }
        assert_eq!(annotation(&desktop, &pid, &id)["note"], metadata["note"]);
        assert_eq!(annotation(&phone, &pid, &peer)["note"], "phone");
    }

    #[test]
    fn token_undo_and_saved_restore_share_the_same_annotated_entries() {
        let (_dir, store) = open();
        let pid = capture(&store, &["1", "2"], true);
        store.ensure_playlist_occurrence_ids(&pid).unwrap();
        let id = annotate(&store, &pid, "1", "first");
        let metadata = annotation(&store, &pid, &id);
        let ids = std::slice::from_ref(&id);
        let (_, token) = store.remove_occurrences_with_undo(&pid, ids).unwrap();
        store
            .restore_playlist_occurrences(&pid, &[token.unwrap()])
            .unwrap();
        assert_eq!(annotation(&store, &pid, &id), metadata);
        let second = store.list_playlist_occurrences(&pid).unwrap()[1]
            .occurrence_id
            .clone();
        store
            .remove_playlist_occurrences(&pid, std::slice::from_ref(&second))
            .unwrap();
        let batch = [id.clone(), second];
        for _ in 0..2 {
            store
                .restore_captured_songs(&pid, Some(&batch), false)
                .unwrap();
            assert_eq!(entry_titles(&store, &pid), songs(&["1", "2"]));
            assert_eq!(annotation(&store, &pid, &id), metadata);
        }
    }

    #[test]
    fn restore_keeps_positions_across_separate_removals() {
        let (_dir, store) = open();
        let pid = capture(&store, &["1", "2", "3"], true);
        store.ensure_playlist_occurrence_ids(&pid).unwrap();
        let id = annotate(&store, &pid, "1", "first");
        let metadata = annotation(&store, &pid, &id);
        for _ in 0..2 {
            let first = store.list_playlist_occurrences(&pid).unwrap()[0]
                .occurrence_id
                .clone();
            store.remove_playlist_occurrences(&pid, &[first]).unwrap();
            capture(&store, &["1", "2", "3"], true);
        }
        store.restore_captured_songs(&pid, None, false).unwrap();
        assert_eq!(annotation(&store, &pid, &id), metadata);
        assert_eq!(entry_titles(&store, &pid), songs(&["1", "2", "3"]));
    }

    /// The person adds song 9 on one of two devices; the source drops song 2 and gets song 4.
    #[test]
    fn a_complete_capture_keeps_songs_added_by_a_person_on_any_device() {
        for on_phone in [true, false] {
            for known_before in [true, false] {
                let what = format!("on phone {on_phone}, synced before the capture {known_before}");
                let (dir, desktop) = open();
                let (phone_dir, phone) = open();
                let pid = capture(&desktop, &["1", "2", "3"], true);
                desktop.ensure_playlist_occurrence_ids(&pid).unwrap();
                settle(&desktop, &phone);
                let owner = if on_phone { &phone } else { &desktop };
                owner.append_playlist_entries(&pid, &[track("9")]).unwrap();
                let occurrence = annotate(owner, &pid, "9", "mine");
                if known_before {
                    settle(&desktop, &phone);
                }
                let desktop = reopened(&dir, desktop);
                let phone = reopened(&phone_dir, phone);

                capture(&desktop, &["4", "3", "1"], true);
                settle(&desktop, &phone);
                for store in [&desktop, &phone] {
                    let mut left = entry_titles(store, &pid);
                    if known_before {
                        // It followed song 3.
                        assert_eq!(left, songs(&["4", "3", "9", "1"]), "{what}");
                    }
                    left.sort();
                    assert_eq!(left, songs(&["1", "3", "4", "9"]), "{what}");
                }
                let owner = if on_phone { &phone } else { &desktop };
                let entry = annotation(owner, &pid, &occurrence);
                assert_eq!(entry["note"], "mine", "{what}");
                assert!(entry["sectionId"].is_string(), "{what}");

                // Nothing the source dropped comes back, also not with the next capture.
                capture(&desktop, &["4", "1"], true);
                settle(&phone, &desktop);
                for store in [&desktop, &phone] {
                    let mut left = entry_titles(store, &pid);
                    left.sort();
                    assert_eq!(left, songs(&["1", "4", "9"]), "{what}");
                }
            }
        }
    }

    /// The person adds song 9 with a note. Then the source has it for a while, and drops it again.
    #[test]
    fn a_song_added_by_a_person_stays_theirs_while_the_source_has_it_too() {
        for on_phone in [true, false] {
            for partial in [false, true] {
                let what = format!("on phone {on_phone}, partial {partial}");
                let (dir, mut desktop) = open();
                let (phone_dir, mut phone) = open();
                let pid = capture(&desktop, &["1", "2"], true);
                desktop.ensure_playlist_occurrence_ids(&pid).unwrap();
                settle(&desktop, &phone);
                let owner = if on_phone { &phone } else { &desktop };
                owner.append_playlist_entries(&pid, &[track("9")]).unwrap();
                let occurrence = annotate(owner, &pid, "9", "mine");
                settle(&desktop, &phone);
                let mut steps = vec![(&["1", "2", "9"][..], true), (&["1", "2", "4"][..], true)];
                if partial {
                    steps.insert(1, (&["9"][..], false));
                    steps.insert(1, (&["2"][..], false));
                }
                steps.push((&["1", "4"][..], true));
                for (ids, complete) in steps {
                    desktop = reopened(&dir, desktop);
                    phone = reopened(&phone_dir, phone);
                    capture(&desktop, ids, complete);
                    settle(&desktop, &phone);
                    let owner = if on_phone { &phone } else { &desktop };
                    let entry = annotation(owner, &pid, &occurrence);
                    assert_eq!(entry["note"], "mine", "{what} {ids:?}");
                    assert!(entry["sectionId"].is_string(), "{what} {ids:?}");
                }
                for store in [&desktop, &phone] {
                    let mut left = entry_titles(store, &pid);
                    left.sort();
                    assert_eq!(left, songs(&["1", "4", "9"]), "{what}");
                }
                // Removed by the person it is gone, and nothing brings it back.
                let owner = if on_phone { &phone } else { &desktop };
                owner
                    .remove_playlist_occurrences(&pid, &[occurrence])
                    .unwrap();
                settle(&desktop, &phone);
                desktop = reopened(&dir, desktop);
                capture(&desktop, &["1", "5"], true);
                settle(&desktop, &phone);
                for store in [&desktop, &phone] {
                    assert_eq!(entry_titles(store, &pid), songs(&["1", "5"]), "{what}");
                }
                // From the source it comes and goes like any other song.
                capture(&desktop, &["1", "9"], true);
                assert_eq!(entry_titles(&desktop, &pid), songs(&["1", "9"]), "{what}");
                capture(&desktop, &["1"], true);
                assert_eq!(entry_titles(&desktop, &pid), songs(&["1"]), "{what}");
            }
        }
    }

    /// A second copy added by a person, put before that of the source, is the one that stays.
    #[test]
    fn a_copy_added_by_a_person_stays_when_the_source_drops_the_song() {
        let (_dir, store) = open();
        let pid = capture(&store, &["1", "2"], true);
        store.ensure_playlist_occurrence_ids(&pid).unwrap();
        capture(&store, &["1", "2"], true);
        store.append_playlist_entries(&pid, &[track("1")]).unwrap();
        store.move_playlist_occurrence(&pid, 2, 0).unwrap();
        let own = store.list_playlist_occurrences(&pid).unwrap()[0]
            .occurrence_id
            .clone();
        capture(&store, &["1", "2", "1"], true);
        capture(&store, &["2"], true);
        let left = store.list_playlist_occurrences(&pid).unwrap();
        // The source had put it behind song 2.
        assert_eq!(entry_titles(&store, &pid), songs(&["2", "1"]));
        assert_eq!(left[1].occurrence_id, own);
    }

    /// Captures of earlier versions do not tell which entries they brought.
    #[test]
    fn a_capture_after_an_upgrade_tells_songs_of_the_source_by_the_earlier_captures() {
        for ordered in [false, true] {
            let (dir, store) = open();
            let pid = capture(&store, &["1", "2", "3"], true);
            capture(&store, &["4"], false);
            if ordered {
                store.ensure_playlist_occurrence_ids(&pid).unwrap();
            }
            store.add_to_collection(&pid, &[track("9")]).unwrap();
            let changed = store
                .lock_connection()
                .unwrap()
                .execute(
                    "UPDATE browser_imports SET payload=json_remove(payload,'$.sourceSongs')
                     WHERE json_extract(payload,'$.sourceSongs') IS NOT NULL",
                    [],
                )
                .unwrap();
            assert_eq!(changed, 2);
            let store = reopened(&dir, store);
            for (ids, expected) in [
                (&["1", "9", "2"][..], &["1", "9", "2"][..]),
                (&["2"][..], &["9", "2"][..]),
            ] {
                capture(&store, ids, true);
                let shown = store.list_tracks("collection", Some(&pid)).unwrap();
                let shown = shown.into_iter().map(|track| track.id).collect::<Vec<_>>();
                assert_eq!(shown, songs(expected), "ordered {ordered}");
            }
        }
    }

    /// The listing a recording is named after can be gone, or all of its listings.
    #[test]
    fn a_member_without_its_first_listing_does_not_stop_a_capture() {
        for ordered in [false, true] {
            for complete in [false, true] {
                let what = format!("ordered {ordered}, complete {complete}");
                let (_dir, store) = open();
                let pid = capture(&store, &["1"], true);
                if ordered {
                    store.ensure_playlist_occurrence_ids(&pid).unwrap();
                }
                store.save_track(&track("alias")).unwrap();
                let members = |store: &Store| {
                    let conn = store.lock_connection().unwrap();
                    let mut statement = conn
                        .prepare("SELECT recording_id FROM collection_members WHERE collection_id=?1 ORDER BY recording_id")
                        .unwrap();
                    let rows = statement
                        .query_map([&pid], |row| row.get::<_, String>(0))
                        .unwrap();
                    rows.collect::<std::result::Result<Vec<_>, _>>().unwrap()
                };
                {
                    let conn = store.lock_connection().unwrap();
                    for id in ["fixture:kept", "fixture:bare"] {
                        conn.execute(
                            "INSERT INTO recordings(id,work_id,version) SELECT ?1,work_id,'' FROM recordings WHERE id='fixture:alias'",
                            [id],
                        )
                        .unwrap();
                        conn.execute(
                            "INSERT INTO collection_members(collection_id,recording_id,position) VALUES(?1,?2,50)",
                            params![pid, id],
                        )
                        .unwrap();
                    }
                    conn.execute(
                        "UPDATE catalog_listings SET recording_id='fixture:kept' WHERE id='fixture:alias'",
                        [],
                    )
                    .unwrap();
                }
                for _ in 0..2 {
                    capture(&store, &["1", "3"], complete);
                    assert_eq!(
                        members(&store),
                        songs(&["1", "3", "bare", "kept"]),
                        "{what}"
                    );
                    if ordered {
                        let mut left = entry_titles(&store, &pid);
                        left.sort();
                        assert_eq!(left, songs(&["1", "3", "alias"]), "{what}");
                    }
                }
            }
        }
    }

    /// The entries of merged songs have different listings; a capture keeps the one that the source names.
    #[test]
    fn a_capture_after_a_merge_keeps_the_entries_of_the_source() {
        let (_dir, store) = open();
        let pid = capture(&store, &["1", "2"], true);
        store.ensure_playlist_occurrence_ids(&pid).unwrap();
        capture(&store, &["1", "2", "1"], true);
        store
            .merge_recordings("fixture:1", &["fixture:2".into()])
            .unwrap();
        capture(&store, &["1", "2", "1"], true);
        assert_eq!(entry_titles(&store, &pid), songs(&["1", "1"]));
    }

    /// Write a note on an entry.
    fn note_on(store: &Store, pid: &str, occurrence: &str, body: &str) {
        let key = notes::entry_note_key(pid, occurrence);
        store
            .set_note("playlist_entry", &key, "", body, None)
            .unwrap();
    }

    /// The notes on the entries of a playlist with their songs. Listing all notes drops those without an entry.
    fn noted(store: &Store, pid: &str) -> Vec<(String, String)> {
        store.list_notes(None, None, 100, 0).unwrap();
        let rows = store.list_playlist_occurrences(pid).unwrap();
        let mut noted = store
            .list_playlist_entry_notes(pid)
            .unwrap()
            .into_iter()
            .map(|note| {
                let row = rows
                    .iter()
                    .find(|row| note.target_key == notes::entry_note_key(pid, &row.occurrence_id))
                    .unwrap();
                (row.listing_id.clone(), note.body)
            })
            .collect::<Vec<_>>();
        noted.sort();
        noted
    }

    #[test]
    fn a_capture_after_a_merge_keeps_the_notes_of_both_entries() {
        let (dir, store) = open();
        let pid = capture(&store, &["1", "2"], true);
        store.ensure_playlist_occurrence_ids(&pid).unwrap();
        capture(&store, &["1", "2", "3"], true);
        for (row, body) in store
            .list_playlist_occurrences(&pid)
            .unwrap()
            .iter()
            .zip(["one", "two"])
        {
            note_on(&store, &pid, &row.occurrence_id, body);
        }
        store
            .merge_recordings("fixture:1", &["fixture:2".into()])
            .unwrap();
        let mut store = store;
        for _ in 0..3 {
            capture(&store, &["1", "2", "3", "4"], true);
            store = reopened(&dir, store);
            assert_eq!(
                noted(&store, &pid),
                [
                    ("fixture:1".to_owned(), "one".to_owned()),
                    ("fixture:2".to_owned(), "two".to_owned())
                ]
            );
            assert_eq!(entry_titles(&store, &pid), songs(&["1", "2", "3", "4"]));
        }
    }

    /// The first capture does not know entries yet. The person adds a copy of song 1 and puts it first.
    #[test]
    fn a_noted_copy_made_before_the_second_capture_is_not_taken_for_that_of_the_source() {
        let (dir, desktop) = open();
        let (phone_dir, phone) = open();
        let pid = capture(&desktop, &["1", "2"], true);
        desktop.ensure_playlist_occurrence_ids(&pid).unwrap();
        settle(&desktop, &phone);
        phone.append_playlist_entries(&pid, &[track("1")]).unwrap();
        phone.move_playlist_occurrence(&pid, 2, 0).unwrap();
        let own = phone.list_playlist_occurrences(&pid).unwrap()[0]
            .occurrence_id
            .clone();
        note_on(&phone, &pid, &own, "mine");
        settle(&desktop, &phone);
        let desktop = reopened(&dir, desktop);
        let phone = reopened(&phone_dir, phone);
        for _ in 0..2 {
            capture(&desktop, &["2"], true);
            settle(&desktop, &phone);
            for store in [&desktop, &phone] {
                assert_eq!(entry_titles(store, &pid), songs(&["1", "2"]));
                assert_eq!(
                    noted(store, &pid),
                    [("fixture:1".to_owned(), "mine".to_owned())]
                );
            }
            let left = phone.list_playlist_occurrences(&pid).unwrap();
            assert_eq!(left[0].occurrence_id, own);
        }
    }

    /// The first capture does not know entries yet. The note is on the song of the source here, and the copy of the
    /// person has none.
    #[test]
    fn a_plain_copy_made_before_the_second_capture_stays_next_to_a_noted_song() {
        let (dir, desktop) = open();
        let (phone_dir, phone) = open();
        let pid = capture(&desktop, &["1", "2"], true);
        desktop.ensure_playlist_occurrence_ids(&pid).unwrap();
        settle(&desktop, &phone);
        let first = phone.list_playlist_occurrences(&pid).unwrap()[0]
            .occurrence_id
            .clone();
        note_on(&phone, &pid, &first, "mine");
        phone.append_playlist_entries(&pid, &[track("1")]).unwrap();
        settle(&desktop, &phone);
        let before = phone.list_playlist_occurrences(&pid).unwrap();
        let mut desktop = reopened(&dir, desktop);
        let mut phone = reopened(&phone_dir, phone);
        // The song of the source stays for its note only.
        for (noted_still, expected) in [(true, &["1", "2", "1"][..]), (false, &["2", "1"][..])] {
            if !noted_still {
                phone
                    .delete_note("playlist_entry", &notes::entry_note_key(&pid, &first))
                    .unwrap();
                settle(&desktop, &phone);
            }
            for _ in 0..2 {
                capture(&desktop, &["2"], true);
                settle(&desktop, &phone);
                desktop = reopened(&dir, desktop);
                phone = reopened(&phone_dir, phone);
                for store in [&desktop, &phone] {
                    assert_eq!(entry_titles(store, &pid), songs(expected));
                    assert_eq!(noted(store, &pid).len(), usize::from(noted_still));
                }
                let after = phone.list_playlist_occurrences(&pid).unwrap();
                assert!(before[usize::from(!noted_still)..]
                    .iter()
                    .map(|row| &row.occurrence_id)
                    .eq(after.iter().map(|row| &row.occurrence_id)));
            }
        }
    }

    /// The source had the song twice and has it once now. The person's copy, put first, is not one of those.
    #[test]
    fn a_plain_copy_stays_when_the_source_has_the_song_less_often() {
        for next in [&["1", "2"][..], &["2"][..]] {
            let (_dir, store) = open();
            let pid = capture(&store, &["1", "2", "1"], true);
            store
                .replace_playlist_entries(&pid, &["1", "2", "1", "1"].map(track))
                .unwrap();
            store.move_playlist_occurrence(&pid, 3, 0).unwrap();
            let own = store.list_playlist_occurrences(&pid).unwrap()[0]
                .occurrence_id
                .clone();
            // As a capture of an earlier version, which only tells how often a song was in the source.
            store
                .lock_connection()
                .unwrap()
                .execute(
                    "UPDATE browser_imports SET payload=json_remove(payload,'$.sourceSongs')",
                    [],
                )
                .unwrap();
            for ids in [&["1", "2"][..], next, &["2"][..]] {
                capture(&store, ids, true);
                let left = store.list_playlist_occurrences(&pid).unwrap();
                assert!(left.iter().any(|row| row.occurrence_id == own), "{ids:?}");
            }
        }
    }

    /// The person replaces the song of the source with a copy of their own before the second capture.
    #[test]
    fn an_own_copy_in_place_of_the_song_of_the_source_stays() {
        let (dir, desktop) = open();
        let (phone_dir, phone) = open();
        let pid = capture(&desktop, &["1", "2"], true);
        desktop.ensure_playlist_occurrence_ids(&pid).unwrap();
        settle(&desktop, &phone);
        let first = phone.list_playlist_occurrences(&pid).unwrap()[0]
            .occurrence_id
            .clone();
        phone.append_playlist_entries(&pid, &[track("1")]).unwrap();
        phone.remove_playlist_occurrences(&pid, &[first]).unwrap();
        settle(&desktop, &phone);
        let ids = |store: &Store| {
            let rows = store.list_playlist_occurrences(&pid).unwrap();
            rows.into_iter()
                .map(|row| row.occurrence_id)
                .collect::<Vec<_>>()
        };
        let (on_desktop, on_phone) = (ids(&desktop), ids(&phone));
        let mut desktop = reopened(&dir, desktop);
        let mut phone = reopened(&phone_dir, phone);
        for _ in 0..2 {
            capture(&desktop, &["2"], true);
            settle(&desktop, &phone);
            desktop = reopened(&dir, desktop);
            phone = reopened(&phone_dir, phone);
            for (store, before) in [(&desktop, &on_desktop), (&phone, &on_phone)] {
                assert_eq!(entry_titles(store, &pid), songs(&["2", "1"]));
                assert_eq!(&ids(store), before);
            }
        }
    }

    /// Whatever gives a captured playlist entries, those of the source are known from then on.
    #[test]
    fn an_own_copy_stays_however_the_playlist_got_its_entries() {
        for complete in [true, false] {
            for way in ["ensure", "append", "replace", "guest"] {
                let (_dir, store) = open();
                let pid = capture(&store, &["1", "2", "3"], complete);
                match way {
                    "ensure" => store.ensure_playlist_occurrence_ids(&pid).unwrap(),
                    "guest" => store
                        .mark_guest_playlist_entries(&pid, &["fixture:1".into()])
                        .unwrap(),
                    "replace" => store
                        .replace_playlist_entries(&pid, &["1", "2", "3", "1"].map(track))
                        .unwrap(),
                    _ => {}
                }
                if way != "replace" {
                    store.append_playlist_entries(&pid, &[track("1")]).unwrap();
                }
                let rows = store.list_playlist_occurrences(&pid).unwrap();
                assert_eq!(entry_titles(&store, &pid), songs(&["1", "2", "3", "1"]));
                store
                    .remove_playlist_occurrences(&pid, &[rows[0].occurrence_id.clone()])
                    .unwrap();
                capture(&store, &["2"], true);
                // Song 3 was from the source.
                assert_eq!(
                    entry_titles(&store, &pid),
                    songs(&["2", "1"]),
                    "{way}, complete {complete}"
                );
                let left = store.list_playlist_occurrences(&pid).unwrap();
                assert_eq!(left[1].occurrence_id, rows[3].occurrence_id);
            }
        }
    }

    /// The first capture knows recordings. One that is another recording by now is rather kept than lost.
    #[test]
    fn an_own_copy_stays_when_songs_were_merged_before_the_playlist_got_entries() {
        for (kept, merged) in [("1", "2"), ("2", "1")] {
            let (_dir, store) = open();
            let pid = capture(&store, &["1", "2", "3"], true);
            store
                .merge_recordings(&format!("fixture:{kept}"), &[format!("fixture:{merged}")])
                .unwrap();
            store.append_playlist_entries(&pid, &[track(kept)]).unwrap();
            let rows = store.list_playlist_occurrences(&pid).unwrap();
            assert_eq!(entry_titles(&store, &pid), songs(&[kept, "3", kept]));
            store
                .remove_playlist_occurrences(&pid, &[rows[0].occurrence_id.clone()])
                .unwrap();
            for _ in 0..2 {
                capture(&store, &["3"], true);
                assert_eq!(entry_titles(&store, &pid), songs(&["3", kept]));
                let left = store.list_playlist_occurrences(&pid).unwrap();
                assert_eq!(left[1].occurrence_id, rows[2].occurrence_id);
            }
        }
    }

    /// A song of the source with a note stays when the source drops it, once, until the note is gone.
    #[test]
    fn a_noted_song_outlives_its_source() {
        let (dir, mut desktop) = open();
        let (phone_dir, mut phone) = open();
        let pid = capture(&desktop, &["1", "2", "3"], true);
        desktop.ensure_playlist_occurrence_ids(&pid).unwrap();
        settle(&desktop, &phone);
        let on_phone = phone.list_playlist_occurrences(&pid).unwrap()[1]
            .occurrence_id
            .clone();
        note_on(&phone, &pid, &on_phone, "mine");
        settle(&desktop, &phone);
        for (ids, expected) in [
            (&["1", "3"][..], &["1", "2", "3"][..]),
            (&["1", "3"][..], &["1", "2", "3"][..]),
            (&["1", "3", "2"][..], &["1", "3", "2"][..]),
            (&["1", "4"][..], &["1", "2", "4"][..]),
        ] {
            desktop = reopened(&dir, desktop);
            phone = reopened(&phone_dir, phone);
            capture(&desktop, ids, true);
            settle(&desktop, &phone);
            for store in [&desktop, &phone] {
                assert_eq!(entry_titles(store, &pid), songs(expected));
                assert_eq!(
                    noted(store, &pid),
                    [("fixture:2".to_owned(), "mine".to_owned())]
                );
            }
        }
        phone
            .delete_note("playlist_entry", &notes::entry_note_key(&pid, &on_phone))
            .unwrap();
        settle(&desktop, &phone);
        capture(&desktop, &["1", "4"], true);
        settle(&desktop, &phone);
        for store in [&desktop, &phone] {
            assert_eq!(entry_titles(store, &pid), songs(&["1", "4"]));
        }
    }

    /// Cue points and a playback range of an entry are only in the layout of the playlist.
    #[test]
    fn an_entry_with_cue_points_or_a_range_stays_too() {
        for field in ["note", "cuePoints", "playbackRange"] {
            let (dir, store) = open();
            let pid = capture(&store, &["1", "2"], true);
            store.ensure_playlist_occurrence_ids(&pid).unwrap();
            let occurrence = annotate(&store, &pid, "2", "");
            let mut hierarchy = store
                .get_json_preference("playlistHierarchy.v1")
                .unwrap()
                .unwrap();
            let value = match field {
                "note" => json!("mine"),
                "cuePoints" => json!([1.5]),
                _ => json!({"startSeconds": 1.0, "endSeconds": 2.0}),
            };
            for entry in hierarchy["playlists"][0]["occurrences"]
                .as_array_mut()
                .unwrap()
            {
                if entry["id"] == json!(occurrence) {
                    entry[field] = value.clone();
                }
            }
            store
                .set_json_preference("playlistHierarchy.v1", &hierarchy)
                .unwrap();
            let store = reopened(&dir, store);
            capture(&store, &["1"], true);
            assert_eq!(annotation(&store, &pid, &occurrence)[field], value);
        }
    }

    /// Without entries of its own a playlist follows the same rule.
    #[test]
    fn a_complete_capture_keeps_songs_added_to_an_unordered_playlist() {
        let (_dir, store) = open();
        let pid = capture(&store, &["1", "2", "3"], true);
        store.add_to_collection(&pid, &[track("9")]).unwrap();
        // The partial capture says nothing about songs 1 and 2, which are still from the source.
        capture(&store, &["3", "4"], false);
        capture(&store, &["3", "1"], true);
        let shown = store.list_tracks("collection", Some(&pid)).unwrap();
        let shown = shown.into_iter().map(|track| track.id).collect::<Vec<_>>();
        assert_eq!(shown, songs(&["3", "9", "1"]));
    }

    /// Earlier versions put the songs of a new capture only into the members of an ordered playlist.
    #[test]
    fn songs_an_earlier_version_only_made_members_are_not_lost() {
        for complete in [false, true] {
            let (dir, store) = open();
            let pid = capture(&store, &["1"], true);
            store.ensure_playlist_occurrence_ids(&pid).unwrap();
            for id in ["2", "9"] {
                store.save_track(&track(id)).unwrap();
                store
                    .lock_connection()
                    .unwrap()
                    .execute(
                        "INSERT INTO collection_members(collection_id,recording_id,position)
                         SELECT ?1,recording_id,50 FROM catalog_listings WHERE id=?2",
                        params![pid, format!("fixture:{id}")],
                    )
                    .unwrap();
            }
            let store = reopened(&dir, store);
            let expected = if complete {
                capture(&store, &["3", "1", "2"], true);
                songs(&["3", "1", "2", "9"])
            } else {
                capture(&store, &["3"], false);
                songs(&["1", "2", "9", "3"])
            };
            assert_eq!(entry_titles(&store, &pid), expected);
            let members: i64 = store
                .lock_connection()
                .unwrap()
                .query_row(
                    "SELECT COUNT(*) FROM collection_members WHERE collection_id=?1",
                    [&pid],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(members, 4);
        }
    }

    #[test]
    fn removed_source_occurrences_stay_removed_across_devices_and_refreshes() {
        for position in [0, 2] {
            let (dir, desktop) = open();
            let (_other, phone) = open();
            let pid = capture(&desktop, &["1", "2", "1"], true);
            settle(&desktop, &phone);
            let id = desktop.list_playlist_occurrences(&pid).unwrap()[position]
                .occurrence_id
                .clone();
            let peer = phone.list_playlist_occurrences(&pid).unwrap()[position]
                .occurrence_id
                .clone();
            phone.remove_playlist_occurrences(&pid, &[peer]).unwrap();
            settle(&desktop, &phone);
            let desktop = reopened(&dir, desktop);
            capture(&desktop, &["1", "2", "1"], false);
            capture(&desktop, &["1", "2", "1", "3"], true);
            settle(&desktop, &phone);
            let expected = if position == 0 {
                songs(&["2", "1", "3"])
            } else {
                songs(&["1", "2", "3"])
            };
            assert_eq!(entry_titles(&desktop, &pid), expected);
            assert_eq!(entry_titles(&phone, &pid), expected);
            desktop
                .restore_captured_songs(&pid, Some(&[id]), false)
                .unwrap();
            capture(&desktop, &["1", "2", "1", "3"], true);
            settle(&desktop, &phone);
            assert_eq!(entry_titles(&phone, &pid), songs(&["1", "2", "1", "3"]));
        }
    }

    #[test]
    fn removal_before_first_play_survives_recapture_until_restored() {
        let (_dir, store) = open();
        let pid = capture(&store, &["1", "2"], true);
        store.remove_from_collection(&pid, &songs(&["1"])).unwrap();
        capture(&store, &["2"], true);
        capture(&store, &["1", "2", "3"], true);
        assert_eq!(entry_titles(&store, &pid), songs(&["2", "3"]));
        store.restore_captured_songs(&pid, None, false).unwrap();
        assert_eq!(entry_titles(&store, &pid), songs(&["1", "2", "3"]));
    }

    #[test]
    fn repeats_in_the_source_come_and_go_with_it() {
        let (_da, a) = open();
        let (_db, b) = open();
        let pid = capture(&a, &["1", "2"], true);
        a.ensure_playlist_occurrence_ids(&pid).unwrap();
        settle(&a, &b);
        for (ids, complete, expected) in [
            (&["1", "2", "1"][..], true, &["1", "2", "1"][..]),
            (&["1", "2", "1"][..], true, &["1", "2", "1"][..]),
            (&["2", "1"][..], true, &["2", "1"][..]),
            (&["2", "2"][..], false, &["2", "1", "2"][..]),
        ] {
            capture(&a, ids, complete);
            assert_eq!(entry_titles(&a, &pid), songs(expected));
            settle(&a, &b);
            assert_eq!(entry_titles(&a, &pid), songs(expected));
            assert_eq!(entry_titles(&b, &pid), songs(expected));
        }
    }

    /// A playlist captured again after it was played, which gives its entries ids of their own.
    #[test]
    fn a_new_capture_shows_in_a_playlist_with_ordered_entries_and_on_other_devices() {
        for repeated in [false, true] {
            let (_da, a) = open();
            let (_db, b) = open();
            let (_dc, unordered) = open();
            let pid = capture(&a, &["1", "2", "3"], true);
            let other = capture(&unordered, &["1", "2", "3"], true);
            a.ensure_playlist_occurrence_ids(&pid).unwrap();
            if repeated {
                let tracks = ["1", "2", "3", "1"].map(track);
                a.replace_playlist_entries(&pid, &tracks).unwrap();
            }
            let before = a.list_playlist_occurrences(&pid).unwrap();
            // A section and a note on song 1.
            let mut hierarchy = a
                .get_json_preference("playlistHierarchy.v1")
                .unwrap()
                .unwrap();
            let section = uuid::Uuid::new_v4().to_string();
            hierarchy["playlists"][0]["sections"] =
                json!([{"id": section, "name": "Part", "position": 0}]);
            hierarchy["playlists"][0]["occurrences"][0]["sectionId"] = json!(section);
            hierarchy["playlists"][0]["occurrences"][0]["note"] = json!("mine");
            a.set_json_preference("playlistHierarchy.v1", &hierarchy)
                .unwrap();
            settle(&a, &b);

            for (ids, complete, expected, with_repeat) in [
                // Only adds, at the end.
                (
                    &["4", "2"][..],
                    false,
                    &["1", "2", "3", "4"][..],
                    &["1", "2", "3", "1", "4"][..],
                ),
                // One more, one gone and another order. The repeat stays behind the song it followed.
                (
                    &["5", "3", "1", "4"][..],
                    true,
                    &["5", "3", "1", "4"][..],
                    &["5", "3", "1", "1", "4"][..],
                ),
            ] {
                assert_eq!(capture(&a, ids, complete), pid);
                capture(&unordered, ids, complete);
                let what = format!("complete {complete}, repeated {repeated}");
                let expected = songs(if repeated { with_repeat } else { expected });
                assert_eq!(entry_titles(&a, &pid), expected, "{what}");
                let shown = |store: &Store, id: &str| {
                    store
                        .list_tracks("collection", Some(id))
                        .unwrap()
                        .into_iter()
                        .map(|track| track.id)
                        .collect::<Vec<_>>()
                };
                assert_eq!(shown(&a, &pid), expected, "{what}");
                if !repeated {
                    assert_eq!(shown(&unordered, &other), expected, "{what}");
                }
                settle(&a, &b);
                assert_eq!(entry_titles(&b, &pid), expected, "{what}");
                assert_eq!(entry_titles(&a, &pid), expected, "{what}");
            }

            let after = a.list_playlist_occurrences(&pid).unwrap();
            for old in &before {
                let stays = after
                    .iter()
                    .any(|new| new.occurrence_id == old.occurrence_id);
                assert_eq!(stays, old.listing_id != "fixture:2");
            }
            let hierarchy = a
                .get_json_preference("playlistHierarchy.v1")
                .unwrap()
                .unwrap();
            let playlist = &hierarchy["playlists"][0];
            assert_eq!(playlist["sections"][0]["name"], "Part");
            let entry = playlist["occurrences"]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["id"] == json!(before[0].occurrence_id))
                .unwrap();
            assert_eq!(entry["sectionId"], json!(section));
            assert_eq!(entry["note"], "mine");
        }
    }

    #[test]
    fn playlist_source_groups_sync_without_source_bindings() {
        let (_da, a) = open();
        let (_db, b) = open();
        let local = playlist_with(&a, &["1"]);
        let provider = playlist_with(&a, &["2"]);
        let snapshot: BrowserSnapshot = serde_json::from_value(json!({
            "schemaVersion": 1, "provider": "youtube", "kind": "playlist",
            "title": "Video mix", "sourceUrl": "https://example.test/private-playlist",
            "capturedAt": "2026-12-14T00:00:00Z", "complete": true, "expectedTotal": 0, "entries": []
        })).unwrap();
        let browser = a
            .import_browser_chart(
                &Chart {
                    id: "fixture-snapshot".into(),
                    provider: snapshot.provider.clone(),
                    title: snapshot.title.clone(),
                    source_url: snapshot.source_url.clone(),
                    fetched_at: snapshot.captured_at.clone(),
                    tracks: vec![],
                    stale: false,
                    warning: None,
                },
                &snapshot,
            )
            .unwrap()
            .collection_id;
        a.set_json_preference(
            "playlistSync.v1",
            &json!({
                "sources": {"/example/private.m3u": {"collectionId": local}}
            }),
        )
        .unwrap();
        a.set_json_preference("remotePlaylists.v1", &json!({
            "bindings": [{
                "provider": "spotify", "collectionId": provider, "url": "https://example.test/account-playlist",
                "accountId": "fixture-account", "writeCapabilities": {"remove": true}
            }]
        })).unwrap();

        a.sync_collect().unwrap();
        let (ops, _) = a
            .sync_ops_for(&b.sync_vv().unwrap(), &all(), 100_000)
            .unwrap();
        let sources = ops
            .iter()
            .filter(|row| row.kind == KIND_PLAYLIST_SOURCE)
            .map(|row| (row.key.as_str(), row.payload.as_str().unwrap()))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(
            sources,
            BTreeMap::from([
                (local.as_str(), "local"),
                (provider.as_str(), "spotify"),
                (browser.as_str(), "youtube"),
            ])
        );
        let mut invalid = ops
            .iter()
            .find(|row| row.kind == KIND_PLAYLIST_SOURCE)
            .unwrap()
            .clone();
        invalid.payload = json!({"provider":"spotify","accountId":"fixture-account"});
        assert!(validate_op(&invalid).is_err());

        settle(&a, &b);
        b.rename_collection(&provider, "Renamed from the phone")
            .unwrap();
        settle(&b, &a);
        for store in [&a, &b] {
            let views = store.list_collection_views().unwrap();
            let grouped = views
                .iter()
                .filter_map(|view| {
                    Some((
                        view.collection.id.as_str(),
                        view.source_provider.as_deref()?,
                    ))
                })
                .collect::<BTreeMap<_, _>>();
            assert_eq!(grouped, sources);
            assert!(views.iter().any(|view| view.collection.id == provider
                && view.collection.name == "Renamed from the phone"));
        }
        assert!(b.list_browser_imports().unwrap().is_empty());
        assert!(b.get_json_preference("playlistSync.v1").unwrap().is_none());
        assert!(b
            .get_json_preference("remotePlaylists.v1")
            .unwrap()
            .is_none());
    }

    #[test]
    fn mixed_playlist_sources_preserve_peers_repair_tombstones_and_delete() {
        let (_da, a) = open();
        let (_db, b) = open();
        let local = playlist_with(&a, &["desktop"]);
        let provider = playlist_with(&a, &["provider"]);
        let phone = playlist_with(&b, &["phone"]);
        a.set_json_preference(
            "playlistSync.v1",
            &json!({
                "sources": {"/fixture/desktop.m3u": {"collectionId": local}}
            }),
        )
        .unwrap();
        a.set_json_preference(
            "remotePlaylists.v1",
            &json!({
                "bindings": [{"collectionId": provider, "provider": "spotify"}]
            }),
        )
        .unwrap();
        b.set_json_preference(
            "playlistSync.v1",
            &json!({
                "sources": {"/fixture/phone.m3u": {"collectionId": phone}}
            }),
        )
        .unwrap();
        settle(&a, &b);
        b.rename_collection(&provider, "Phone rename").unwrap();
        settle(&b, &a);
        let assert_groups = || {
            for store in [&a, &b] {
                for (id, group) in [(&local, "local"), (&provider, "spotify"), (&phone, "local")] {
                    assert_eq!(
                        store
                            .sync_record(KIND_PLAYLIST_SOURCE, id)
                            .unwrap()
                            .unwrap()
                            .1,
                        json!(group)
                    );
                }
                assert_eq!(store.sync_collect().unwrap(), 0);
            }
        };
        assert_groups();

        // Reproduce a tombstone produced by the former incomplete phone snapshot.
        {
            let conn = b.lock_connection().unwrap();
            let device = sync_device_id_in(&conn).unwrap();
            let hlc = Store::next_hlc(&conn, &device).unwrap();
            write_record(
                &conn,
                KIND_PLAYLIST_SOURCE,
                &local,
                &hlc,
                &device,
                true,
                "",
                &json!("local"),
            )
            .unwrap();
        }
        push(&b, &a);
        assert!(a
            .sync_record(KIND_PLAYLIST_SOURCE, &local)
            .unwrap()
            .is_none());
        settle(&a, &b);
        assert_groups();

        // Removing the owner's last binding is a real deletion, not a label to retain.
        b.set_json_preference("playlistSync.v1", &json!({"sources": {}}))
            .unwrap();
        settle(&b, &a);
        for store in [&a, &b] {
            assert!(store
                .sync_record(KIND_PLAYLIST_SOURCE, &phone)
                .unwrap()
                .is_none());
            assert!(store
                .list_collection_views()
                .unwrap()
                .iter()
                .any(|view| view.collection.id == phone && view.source_provider.is_none()));
        }
        // Deleting a peer-authored playlist also deletes its grouping.
        b.delete_collection(&provider).unwrap();
        settle(&b, &a);
        for store in [&a, &b] {
            assert!(store
                .sync_record(KIND_PLAYLIST_SOURCE, &provider)
                .unwrap()
                .is_none());
            assert_eq!(store.sync_collect().unwrap(), 0);
        }
    }

    #[test]
    fn concurrent_reorders_and_inserts_keep_every_entry() {
        let (_da, a) = open();
        let (_db, b) = open();
        let pid = playlist_with(&a, &["1", "2", "3", "4"]);
        settle(&a, &b);
        // A moves track 4 to the front; B (concurrently) appends 5 and swaps nothing else.
        let ids = |s: &Store| entry_titles(s, &pid);
        let mut order: Vec<Track> = ["4", "1", "2", "3"].iter().map(|i| track(i)).collect();
        a.replace_playlist_entries(&pid, &order).unwrap();
        order = ["1", "2", "3", "4", "5"].iter().map(|i| track(i)).collect();
        b.replace_playlist_entries(&pid, &order).unwrap();
        // Both also insert a track at the same spot.
        settle(&a, &b);
        let (fa, fb) = (ids(&a), ids(&b));
        assert_eq!(fa, fb, "both devices converge to the same order");
        let mut sorted = fa.clone();
        sorted.sort();
        assert_eq!(
            sorted,
            [
                "fixture:1",
                "fixture:2",
                "fixture:3",
                "fixture:4",
                "fixture:5"
            ],
            "no entry lost"
        );
        assert_eq!(fa[0], "fixture:4", "A's move survived B's append");
    }

    #[test]
    fn simultaneous_inserts_at_the_same_slot_are_both_kept() {
        let (_da, a) = open();
        let (_db, b) = open();
        let pid = playlist_with(&a, &["1", "2"]);
        settle(&a, &b);
        let mk = |ids: &[&str]| ids.iter().map(|i| track(i)).collect::<Vec<_>>();
        a.replace_playlist_entries(&pid, &mk(&["1", "A", "2"]))
            .unwrap();
        b.replace_playlist_entries(&pid, &mk(&["1", "B", "2"]))
            .unwrap();
        settle(&a, &b);
        assert_eq!(entry_titles(&a, &pid), entry_titles(&b, &pid));
        assert_eq!(entry_titles(&a, &pid).len(), 4);
        let order = entry_titles(&a, &pid);
        assert_eq!(order[0], "fixture:1");
        assert_eq!(order[3], "fixture:2");
    }

    #[test]
    fn entry_notes_follow_the_entry_across_a_reorder() {
        let (_da, a) = open();
        let (_db, b) = open();
        let pid = playlist_with(&a, &["1", "2"]);
        let occ = a.list_playlist_occurrences(&pid).unwrap();
        a.set_note(
            "playlist_entry",
            &notes::entry_note_key(&pid, &occ[0].occurrence_id),
            "One",
            "first!",
            None,
        )
        .unwrap();
        settle(&a, &b);
        let bocc = b.list_playlist_occurrences(&pid).unwrap();
        let note = b
            .get_note(
                "playlist_entry",
                &notes::entry_note_key(&pid, &bocc[0].occurrence_id),
            )
            .unwrap()
            .unwrap();
        assert_eq!(note.body, "first!");
        // Reorder on a: the note stays on track 1.
        a.replace_playlist_entries(&pid, &[track("2"), track("1")])
            .unwrap();
        settle(&a, &b);
        let bocc = b.list_playlist_occurrences(&pid).unwrap();
        assert_eq!(bocc[1].listing_id, "fixture:1");
        assert_eq!(
            b.get_note(
                "playlist_entry",
                &notes::entry_note_key(&pid, &bocc[1].occurrence_id)
            )
            .unwrap()
            .unwrap()
            .body,
            "first!"
        );
        // A note can return to the creator's original occurrence ID, which
        // uses the default identity without a redundant mapping row.
        b.set_note(
            "playlist_entry",
            &notes::entry_note_key(&pid, &bocc[1].occurrence_id),
            "One",
            "edited on b",
            None,
        )
        .unwrap();
        settle(&a, &b);
        let body = a
            .get_note(
                "playlist_entry",
                &notes::entry_note_key(&pid, &occ[0].occurrence_id),
            )
            .unwrap()
            .unwrap()
            .body;
        // b edited the text with a's version in view: it simply replaces it
        // (only edits made without seeing each other keep both texts).
        assert_eq!(body, "edited on b");
    }

    #[test]
    fn settings_sync_only_the_allow_listed_fields() {
        let (_da, a) = open();
        let (_db, b) = open();
        let mut s = a.settings().unwrap();
        s.play_radio_on_click = !s.play_radio_on_click;
        assert!(!s.mark_missing_downloads);
        s.mark_missing_downloads = true;
        s.music_directory = "/home/a/music".into();
        a.save_settings(&s).unwrap();
        settle(&a, &b);
        let got = b.settings().unwrap();
        assert_eq!(got.play_radio_on_click, s.play_radio_on_click);
        assert!(got.mark_missing_downloads);
        assert_ne!(
            got.music_directory, "/home/a/music",
            "paths are device specific"
        );
        // A malicious peer cannot write a setting that is not on the list.
        let bad = SyncOp {
            delivery: None,
            base: None,
            ancestors: vec![],
            archived_text: None,
            kind: KIND_SETTING.into(),
            key: "musicDirectory".into(),
            hlc: format_hlc(chrono::Utc::now().timestamp_millis(), 0, "evil"),
            origin: "evil".into(),
            deleted: false,
            payload: json!("/etc"),
        };
        assert_eq!(b.sync_apply(&[bad], &all()).unwrap().rejected, 1);
    }

    #[test]
    fn organization_result_reports_only_materialized_changes() {
        let (_dir, store) = open();
        let now = chrono::Utc::now().timestamp_millis();
        let mut op = SyncOp {
            delivery: None,
            base: None,
            ancestors: vec![],
            archived_text: None,
            kind: KIND_SIDEBAR.into(),
            key: SIDEBAR_KEY.into(),
            hlc: format_hlc(now, 0, "peer"),
            origin: "peer".into(),
            deleted: false,
            payload: json!({"sections":[{"id":"s1","name":"Dance"}],"assignments":{}}),
        };
        let categories = vec![CATEGORY_LIBRARY.into()];
        assert!(
            !store
                .sync_apply(&[], &categories)
                .unwrap()
                .playlist_organization_changed
        );
        assert!(
            store
                .sync_apply(&[op.clone()], &categories)
                .unwrap()
                .playlist_organization_changed
        );
        assert!(
            !store
                .sync_apply(&[op.clone()], &categories)
                .unwrap()
                .playlist_organization_changed
        );
        op.hlc = format_hlc(now, 1, "peer");
        assert!(
            !store
                .sync_apply(&[op.clone()], &categories)
                .unwrap()
                .playlist_organization_changed
        );
        op.hlc = format_hlc(now, 2, "peer");
        op.payload = json!({"sections":{},"assignments":{}});
        assert!(
            !store
                .sync_apply(&[op], &categories)
                .unwrap()
                .playlist_organization_changed
        );
    }

    #[test]
    fn pasted_lyrics_follow_settings_sync_and_can_be_removed() {
        let (_da, a) = open();
        let (_db, b) = open();
        let key = format!("lyrics.choice.v1.{}", "a".repeat(64));
        let choice = json!({"provider":"pasted","text":format!("[00:02]Example\n{}", "\"".repeat(150 * 1024))});
        a.set_json_preference(&key, &choice).unwrap();
        assert!(!kind_allowed(
            KIND_PASTED_LYRICS,
            &[CATEGORY_LIBRARY.into()]
        ));
        settle(&a, &b);
        assert_eq!(b.get_json_preference(&key).unwrap(), Some(choice));
        b.clear_json_preference_if_field_matches(&key, "provider", "pasted")
            .unwrap();
        settle(&a, &b);
        assert_eq!(a.get_json_preference(&key).unwrap(), Some(json!({})));
    }

    #[test]
    fn playlist_sections_and_names_follow_to_the_other_device() {
        let (_da, a) = open();
        let (_db, b) = open();
        let layout = json!({
            "sections": [{"id": "s1", "name": "Dance"}],
            "assignments": {"p1": "s1"},
            "names": {"p1": "Friday"},
            "showAccountPlaylists": {"spotify": true, "youtube": false},
        });
        a.set_json_preference(SIDEBAR_PREFERENCE, &layout).unwrap();
        settle(&a, &b);
        assert_eq!(
            b.get_json_preference(SIDEBAR_PREFERENCE).unwrap(),
            Some(layout)
        );
        // A device without a layout never removes the other's.
        let (_dc, c) = open();
        settle(&b, &c);
        settle(&c, &a);
        assert!(a.get_json_preference(SIDEBAR_PREFERENCE).unwrap().is_some());
        // A field this version does not know is dropped, not stored (the reader refuses it).
        let extra = SyncOp {
            delivery: None,
            base: None,
            ancestors: vec![],
            archived_text: None,
            kind: KIND_SIDEBAR.into(),
            key: SIDEBAR_KEY.into(),
            hlc: format_hlc(chrono::Utc::now().timestamp_millis(), 0, "peer"),
            origin: "peer".into(),
            deleted: false,
            payload: json!({"sections": [], "assignments": {}, "futureField": 1}),
        };
        b.sync_apply(&[extra], &all()).unwrap();
        assert_eq!(
            b.get_json_preference(SIDEBAR_PREFERENCE).unwrap(),
            Some(json!({"sections": [], "assignments": {}}))
        );
    }

    #[test]
    fn far_future_clocks_and_bad_ops_are_rejected() {
        let (_d, a) = open();
        let future = SyncOp {
            delivery: None,
            base: None,
            ancestors: vec![],
            archived_text: None,
            kind: KIND_NOTE.into(),
            key: "artist|x".into(),
            hlc: format_hlc(
                chrono::Utc::now().timestamp_millis() + 3 * MAX_CLOCK_SKEW_MS,
                0,
                "p",
            ),
            origin: "p".into(),
            deleted: false,
            payload: json!({"kind":"artist","key":"x","body":"b"}),
        };
        let unknown = SyncOp {
            delivery: None,
            base: None,
            ancestors: vec![],
            archived_text: None,
            kind: "secrets".into(),
            ..future.clone()
        };
        let out = a.sync_apply(&[future, unknown], &all()).unwrap();
        assert_eq!(out.rejected, 2);
        assert_eq!(out.applied, 0);
    }

    #[test]
    fn remote_stop_checks_current_state_and_preserves_removal() {
        let (_d, store) = open();
        let peer = "peer";
        store
            .sync_peer_activate(peer, "Phone", &["library".into()], "responder")
            .unwrap();
        store.sync_set_meta("stopped-by:peer", "us").unwrap();
        // Old versions could leave owner metadata on a successfully resumed row.
        store
            .sync_record_peer_stop(peer, "Remote stopped", SyncPeerStop::Remote)
            .unwrap();
        assert_eq!(
            store.sync_meta("stopped-by:peer").unwrap().as_deref(),
            Some("them")
        );
        let stopped = store.sync_peer(peer).unwrap();
        let checked = std::cell::Cell::new(false);
        let error = store
            .sync_peer_resume(peer, true, || {
                if checked.replace(true) {
                    Err("new stop".into())
                } else {
                    Ok(())
                }
            })
            .unwrap_err();
        assert_eq!(error, "new stop");
        assert_eq!(store.sync_peer(peer).unwrap(), stopped);
        assert_eq!(
            store.sync_meta("stopped-by:peer").unwrap().as_deref(),
            Some("them")
        );

        assert!(store.sync_peer_resume(peer, true, || Ok(())).unwrap());
        assert_eq!(store.sync_peer(peer).unwrap().unwrap().state, "active");
        assert!(store.sync_meta("stopped-by:peer").unwrap().is_none());

        store
            .sync_record_peer_stop(peer, "Removed", SyncPeerStop::Removed)
            .unwrap();
        let removed = store.sync_peer(peer).unwrap();
        store
            .sync_record_peer_stop(peer, "Remote stopped again", SyncPeerStop::Remote)
            .unwrap();
        store
            .sync_record_peer_stop(
                peer,
                "Local stopped again",
                SyncPeerStop::Local {
                    notice: Some("new"),
                },
            )
            .unwrap();
        assert!(!store.sync_peer_resume(peer, true, || Ok(())).unwrap());
        assert!(!store.sync_peer_resume(peer, false, || Ok(())).unwrap());
        assert_eq!(store.sync_peer(peer).unwrap(), removed);
        assert_eq!(
            store.sync_meta("stopped-by:peer").unwrap().as_deref(),
            Some("removed")
        );
        assert!(store.sync_meta("stop-notice:peer").unwrap().is_none());
    }

    #[test]
    fn a_stop_notice_failure_rolls_back_the_peer_state_and_reason() {
        let (_d, store) = open();
        store
            .sync_peer_activate("peer", "Phone", &["library".into()], "initiator")
            .unwrap();
        store.lock_connection().unwrap().execute_batch(
            "CREATE TRIGGER fail_notice BEFORE INSERT ON sync_meta
             WHEN NEW.key='stop-notice:peer' BEGIN SELECT RAISE(ABORT, 'test notice failure'); END;"
        ).unwrap();
        let before = store.sync_peer("peer").unwrap();
        let error = store
            .sync_record_peer_stop(
                "peer",
                "Local stopped",
                SyncPeerStop::Local {
                    notice: Some("new"),
                },
            )
            .unwrap_err();
        assert!(error.contains("test notice failure"), "{error}");
        assert_eq!(store.sync_peer("peer").unwrap(), before);
        assert!(store.sync_meta("stopped-by:peer").unwrap().is_none());
        assert!(store.sync_meta("stop-notice:peer").unwrap().is_none());
    }

    #[test]
    fn peers_track_cursors_and_pending_changes() {
        let (_d, a) = open();
        a.sync_peer_activate("peer1", "Phone", &["library".into()], "initiator")
            .unwrap();
        a.set_note("artist", "name:x", "X", "n", None).unwrap();
        a.sync_collect().unwrap();
        let pending = a.sync_pending_for("peer1").unwrap();
        assert!(pending >= 1);
        let (ops, more) = a
            .sync_ops_for(&BTreeMap::new(), &["library".into()], 100)
            .unwrap();
        assert!(!more);
        assert_eq!(pending, ops.len() as i64);
        let vv = a.sync_vv().unwrap();
        a.sync_peer_progress("peer1", Some(&vv), 2, None).unwrap();
        assert_eq!(a.sync_pending_for("peer1").unwrap(), 0);
        let p = a.sync_peer("peer1").unwrap().unwrap();
        assert_eq!((p.conflicts_resolved, p.state.as_str()), (2, "active"));
        assert!(a.sync_peer_stop("peer1").unwrap());
        assert_eq!(a.sync_peer("peer1").unwrap().unwrap().state, "stopped");
    }

    /// Hub topology: `x` and `y` only ever talk to `hub`.
    fn via_hub(x: &Store, hub: &Store) {
        push(x, hub);
        push(hub, x);
    }

    #[test]
    fn playlist_rebuild_uses_an_exact_indexed_entry_range() {
        let (_dir, store) = open();
        let conn = store.lock_connection().unwrap();
        for (kind, key, deleted) in [
            (KIND_ENTRY, "abc%_/1", false),
            (KIND_ENTRY, "abc%_/2", false),
            (KIND_ENTRY, "abc%_/3", true),
            (KIND_ENTRY, "ABC%_/1", false),
            (KIND_ENTRY, "abc%_0/1", false),
            (KIND_ENTRY, "abcd/1", false),
            (KIND_NOTE, "abc%_/1", false),
        ] {
            conn.execute(
                "INSERT INTO sync_records(kind,key,hlc,origin,deleted) VALUES(?1,?2,'','',?3)",
                params![kind, key, deleted],
            )
            .unwrap();
        }
        let args = params![KIND_ENTRY, "abc%_/", "abc%_0"];
        let mut query = conn.prepare(LIVE_PLAYLIST_ENTRY_RECORDS_SQL).unwrap();
        let keys = query
            .query_map(args, |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<BTreeSet<_>>>()
            .unwrap();
        assert_eq!(keys, BTreeSet::from(["abc%_/1".into(), "abc%_/2".into()]));
        let plan = conn
            .query_row(
                &format!("EXPLAIN QUERY PLAN {LIVE_PLAYLIST_ENTRY_RECORDS_SQL}"),
                params![KIND_ENTRY, "abc%_/", "abc%_0"],
                |row| row.get::<_, String>(3),
            )
            .unwrap();
        assert!(plan.contains("(kind=? AND key>? AND key<?)"), "{plan}");
    }

    #[test]
    fn delivery_pages_seek_by_sequence_and_lookup_records_by_key() {
        let (_dir, store) = open();
        let conn = store.lock_connection().unwrap();
        let mut stmt = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {PENDING_SQL}"))
            .unwrap();
        let plan = stmt
            .query_map(params!["note", "origin", 0], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
            .join("\n");
        assert!(
            plan.contains(
                "SEARCH o USING INDEX sync_outbox_stream (stream=? AND origin=? AND seq>?)"
            ),
            "{plan}"
        );
        assert!(
            plan.contains("SEARCH r USING INDEX sqlite_autoindex_sync_records_1"),
            "{plan}"
        );
    }

    #[test]
    fn independent_connection_floor_ignores_unrelated_peer_origins() {
        let (_dir, store) = open();
        let origin = store.sync_device_id().unwrap();
        store
            .sync_put_local(
                KIND_SEALED,
                "slskd/recipient",
                &json!({"from": origin, "sealed": "fixture"}),
            )
            .unwrap();
        let connection = store
            .sync_ops_for(&BTreeMap::new(), &all(), 100)
            .unwrap()
            .0
            .into_iter()
            .find(|op| op.kind == KIND_SEALED)
            .unwrap();
        store
            .set_note("artist", "name:later", "Later", "library", None)
            .unwrap();
        store.sync_collect().unwrap();
        let mut vv = store.sync_vv().unwrap();
        vv.insert("@connections-v1".into(), "~1".into());
        vv.insert("@connections-enabled".into(), "~1".into());
        vv.insert(
            "unknown-peer-origin".into(),
            "0000000000000-000000-unknown".into(),
        );
        vv.remove(&cursor(&origin, KIND_SEALED, &origin));
        let (ops, more) = store.sync_ops_for(&vv, &all(), 1).unwrap();
        assert_eq!(ops, vec![connection]);
        assert!(!more);
        store
            .sync_peer_activate("modern", "Modern", &all(), "initiator")
            .unwrap();
        store
            .sync_peer_progress("modern", Some(&vv), 0, None)
            .unwrap();
        assert!(!store
            .sync_peer("modern")
            .unwrap()
            .unwrap()
            .vv
            .contains_key("unknown-peer-origin"));
        assert_eq!(store.sync_pending_for("modern").unwrap(), 1);
    }

    #[test]
    fn playlist_sections_replay_through_hub_after_legacy_library_progress() {
        let (_dd, desktop) = open();
        let (_dh, hub) = open();
        let (_dp, phone) = open();
        let origin = desktop.sync_device_id().unwrap();
        let hlc = format_hlc(chrono::Utc::now().timestamp_millis(), 1, &origin);
        let assignment = SyncOp {
            delivery: None,
            base: None,
            ancestors: vec![],
            archived_text: None,
            kind: KIND_PLAYLIST_SECTION_ASSIGNMENT.into(),
            key: "playlist/stable-entry".into(),
            hlc: hlc.clone(),
            origin: origin.clone(),
            deleted: false,
            payload: json!({"sectionId":null}),
        };
        assert!(validate_op(&assignment).is_ok());
        assert!(validate_op(&SyncOp {
            delivery: None,
            base: None,
            ancestors: vec![],
            archived_text: None,
            payload: json!({}),
            ..assignment.clone()
        })
        .is_err());
        assert_eq!(
            desktop
                .sync_apply(&[assignment.clone()], &all())
                .unwrap()
                .applied,
            1
        );

        let mut legacy_vv = phone.sync_vv().unwrap();

        legacy_vv.insert(origin.clone(), hlc.clone());
        legacy_vv.insert(format!("@library:{origin}"), hlc);
        assert_eq!(push(&desktop, &hub).rejected, 0);
        let (ops, _) = hub.sync_ops_for(&legacy_vv, &all(), 100).unwrap();
        assert!(ops.iter().any(|op| op.hlc == assignment.hlc));
        assert_eq!(phone.sync_apply(&ops, &all()).unwrap().rejected, 0);
        let (repeat, _) = hub
            .sync_ops_for(&phone.sync_vv().unwrap(), &all(), 100)
            .unwrap();
        assert!(!repeat.iter().any(|op| op.hlc == assignment.hlc));
    }

    #[test]
    fn library_progress_cannot_acknowledge_a_withheld_sign_out() {
        let (_dir, store) = open();
        let origin = store.sync_device_id().unwrap();
        store
            .sync_peer_activate("phone", "Phone", &all(), "initiator")
            .unwrap();
        store
            .sync_put_local(
                KIND_SEALED,
                "slskd/recipient",
                &json!({"from": origin,"sealed":"fixture"}),
            )
            .unwrap();
        store
            .sync_delete_local(KIND_SEALED, "slskd/recipient")
            .unwrap();
        let mut vv = store.sync_vv().unwrap();
        let clock = vv.remove(&cursor(&origin, KIND_SEALED, &origin)).unwrap();
        vv.insert("@connections-enabled".into(), "0".into());
        store
            .sync_peer_progress("phone", Some(&vv), 0, None)
            .unwrap();
        assert!(!store
            .sync_peer("phone")
            .unwrap()
            .unwrap()
            .vv
            .contains_key(&cursor(&origin, KIND_SEALED, &origin)));
        assert_eq!(store.sync_compact_at(i64::MAX).unwrap(), 0);
        vv.insert(cursor(&origin, KIND_SEALED, &origin), clock);
        vv.insert("@connections-enabled".into(), "1".into());
        store
            .sync_peer_progress("phone", Some(&vv), 0, None)
            .unwrap();
        assert_eq!(store.sync_compact_at(i64::MAX).unwrap(), 1);
    }

    #[test]
    fn shared_progress_cannot_acknowledge_a_withheld_library_deletion() {
        let (_dir, store) = open();
        let origin = store.sync_device_id().unwrap();
        let library_key = cursor(&origin, KIND_NOTE, &origin);
        store
            .sync_peer_activate("phone", "Phone", &all(), "responder")
            .unwrap();
        store
            .set_note("artist", "name:private", "Private", "note", None)
            .unwrap();
        store.sync_collect().unwrap();
        let live = store.sync_vv().unwrap()[&library_key].clone();
        store.delete_note("artist", "name:private").unwrap();
        store.sync_collect().unwrap();
        store
            .sync_put_local(
                KIND_SEALED,
                "slskd/recipient",
                &json!({"from": origin,"sealed":"fixture"}),
            )
            .unwrap();

        let mut vv = store.sync_vv().unwrap();
        let tombstone = vv.insert(library_key.clone(), live).unwrap();
        assert!(vv.contains_key(&cursor(&origin, KIND_SEALED, &origin)));
        store
            .sync_peer_progress("phone", Some(&vv), 0, None)
            .unwrap();
        assert_eq!(store.sync_compact_at(i64::MAX).unwrap(), 0);
        let (ops, _) = store.sync_ops_for(&vv, &all(), 100).unwrap();
        assert!(ops.iter().any(|op| op.kind == KIND_NOTE
            && op.deleted
            && op.delivery.as_ref().unwrap().1.to_string() == tombstone));

        let legacy = BTreeMap::from([(
            origin.clone(),
            store
                .sync_record(KIND_SEALED, "slskd/recipient")
                .unwrap()
                .unwrap()
                .0,
        )]);
        store
            .sync_peer_progress("phone", Some(&legacy), 0, None)
            .unwrap();
        assert_eq!(store.sync_compact_at(i64::MAX).unwrap(), 0);

        vv.insert(library_key, tombstone);
        store
            .sync_peer_progress("phone", Some(&vv), 0, None)
            .unwrap();
        assert_eq!(store.sync_compact_at(i64::MAX).unwrap(), 1);
    }

    #[test]
    fn withheld_connections_survive_shared_cursor_progress_and_reenable() {
        let (_da, a) = open();
        let (db, b) = open();
        let (_dc, c) = open();
        a.sync_put_local(
            KIND_SEALED,
            "slskd/recipient",
            &json!({"from": a.sync_device_id().unwrap(), "sealed": "fixture"}),
        )
        .unwrap();
        let (envelopes, _) = a.sync_ops_for(&BTreeMap::new(), &all(), 100_000).unwrap();
        b.sync_apply_peer_with("a", false, &envelopes, &all(), false)
            .unwrap();
        assert!(b
            .sync_record(KIND_SEALED, "slskd/recipient")
            .unwrap()
            .is_none());
        assert!(b
            .sync_ops_for(&BTreeMap::new(), &all(), 100_000)
            .unwrap()
            .0
            .iter()
            .all(|op| op.kind != KIND_SEALED));
        // Quarantined envelopes never advance a receipt.
        assert!(!b.sync_vv().unwrap().contains_key(&cursor(
            &a.sync_device_id().unwrap(),
            KIND_SEALED,
            &a.sync_device_id().unwrap()
        )));
        a.set_note("artist", "name:later", "Later", "library", None)
            .unwrap();
        a.sync_collect().unwrap();
        let (later, _) = a
            .sync_ops_for(&b.sync_vv().unwrap(), &all(), 100_000)
            .unwrap();
        b.sync_apply_peer_with("a", false, &later, &all(), false)
            .unwrap();
        assert!(b.get_note("artist", "name:later").unwrap().is_some());
        drop(b);
        let b = Store::open(
            &db.path().join("l.sqlite"),
            Arc::new(crate::hooks::NoopStoreHooks),
        )
        .unwrap();
        b.sync_apply_peer_with("a", true, &[], &all(), false)
            .unwrap();
        assert!(b
            .sync_record(KIND_SEALED, "slskd/recipient")
            .unwrap()
            .is_some());
        // A receiver whose library cursor has advanced still requests the original envelope.
        let mut vector = a.sync_vv().unwrap();
        vector.remove(&cursor(
            &a.sync_device_id().unwrap(),
            KIND_SEALED,
            &a.sync_device_id().unwrap(),
        ));
        let (replayed, _) = a.sync_ops_for(&vector, &all(), 100_000).unwrap();
        let replay = replayed.iter().find(|op| op.kind == KIND_SEALED).unwrap();
        assert_eq!(
            replay,
            envelopes.iter().find(|op| op.kind == KIND_SEALED).unwrap()
        );
        c.sync_apply_with(&replayed, &all(), false).unwrap();
        assert!(c
            .sync_record(KIND_SEALED, "slskd/recipient")
            .unwrap()
            .is_some());
        assert!(a
            .sync_ops_for(&c.sync_vv().unwrap(), &all(), 100_000)
            .unwrap()
            .0
            .iter()
            .all(|op| op.kind != KIND_SEALED));
    }

    #[test]
    fn independent_connection_cursor_pages_original_records_and_tombstones() {
        let (_da, a) = open();
        let (_db, b) = open();
        let from = a.sync_device_id().unwrap();
        for provider in ["slskd", "lastfm", "discogs"] {
            a.sync_put_local(
                KIND_SEALED,
                &format!("{provider}/recipient"),
                &json!({"from": from, "provider": provider, "sealed": "fixture"}),
            )
            .unwrap();
        }
        a.sync_delete_local(KIND_SEALED, "lastfm/recipient")
            .unwrap();
        a.set_note("artist", "name:after", "After", "after all envelopes", None)
            .unwrap();
        a.sync_collect().unwrap();
        let library = vec![CATEGORY_LIBRARY.to_owned()];
        let (ops, _) = a
            .sync_ops_for(&b.sync_vv().unwrap(), &library, 100_000)
            .unwrap();
        b.sync_apply_with(&ops, &library, false).unwrap();
        let mut count = 0;
        loop {
            let (ops, more) = a.sync_ops_for(&b.sync_vv().unwrap(), &all(), 1).unwrap();
            count += ops.iter().filter(|op| op.kind == KIND_SEALED).count();
            b.sync_apply_with(&ops, &all(), false).unwrap();
            if !more {
                break;
            }
            assert!(count <= 3, "connection replay made no forward progress");
        }
        assert_eq!(count, 3);
        assert!(b
            .sync_record(KIND_SEALED, "slskd/recipient")
            .unwrap()
            .is_some());
        assert!(b
            .sync_record(KIND_SEALED, "lastfm/recipient")
            .unwrap()
            .is_none());
        assert!(a
            .sync_ops_for(&b.sync_vv().unwrap(), &all(), 1)
            .unwrap()
            .0
            .is_empty());
    }

    #[test]
    fn changes_reach_an_offline_device_through_the_hub_alone() {
        let (_dd, desktop) = open();
        let (_dp, phone) = open();
        let (_dh, hub) = open();
        let pid = playlist_with(&desktop, &["1", "2"]);
        desktop
            .set_note("artist", "name:x", "X", "from desktop", None)
            .unwrap();
        via_hub(&desktop, &hub);
        // Desktop is now gone; the phone catches up from the hub only.
        via_hub(&phone, &hub);
        assert_eq!(entry_titles(&phone, &pid), ["fixture:1", "fixture:2"]);
        assert_eq!(
            phone.get_note("artist", "name:x").unwrap().unwrap().body,
            "from desktop"
        );
        // No echo: a second round moves nothing.
        assert_eq!(push(&phone, &hub).applied + push(&hub, &phone).applied, 0);
        assert_eq!(push(&hub, &desktop).applied, 0);
    }

    #[test]
    fn concurrent_edits_on_two_devices_converge_through_the_hub() {
        let (_dd, desktop) = open();
        let (_dp, phone) = open();
        let (_dh, hub) = open();
        let pid = playlist_with(&desktop, &["1", "2", "3"]);
        via_hub(&desktop, &hub);
        via_hub(&phone, &hub);
        desktop
            .replace_playlist_entries(&pid, &[track("3"), track("1"), track("2")])
            .unwrap();
        desktop
            .set_note("artist", "name:y", "Y", "d", None)
            .unwrap();
        phone
            .replace_playlist_entries(&pid, &[track("1"), track("2"), track("3"), track("4")])
            .unwrap();
        phone.set_note("artist", "name:y", "Y", "p", None).unwrap();
        for _ in 0..3 {
            via_hub(&desktop, &hub);
            via_hub(&phone, &hub);
        }
        for store in [&desktop, &phone, &hub] {
            assert_eq!(entry_titles(store, &pid), entry_titles(&hub, &pid));
        }
        assert_eq!(entry_titles(&hub, &pid).len(), 4, "no entry lost");
        let note = |s: &Store| s.get_note("artist", "name:y").unwrap().unwrap().body;
        assert_eq!(note(&desktop), note(&phone));
        assert_eq!(note(&phone), note(&hub));
    }

    #[test]
    fn eligible_compaction_adds_tombstone_index_to_existing_store() {
        let (dir, store) = open();
        let origin = "fixture-origin";
        let now = 1_700_000_000_000;
        let recent = format_hlc(now, 0, origin);
        let old = format_hlc(now - (TRASH_DAYS + 1) * 24 * 3600 * 1000, 0, origin);
        {
            let conn = store.lock_connection().unwrap();
            conn.execute("DELETE FROM sync_meta WHERE key='delivery-v2'", [])
                .unwrap();
            conn.execute(
                "INSERT INTO sync_records(kind,key,hlc,origin,deleted) VALUES
                     (?1,'fixture-live',?2,?4,0),
                     (?1,'fixture-old',?2,?4,1),
                     (?1,'fixture-recent',?3,?4,1)",
                params![KIND_NOTE, old, recent, origin],
            )
            .unwrap();
        }
        drop(store);

        let reopened = Store::open(
            &dir.path().join("l.sqlite"),
            Arc::new(crate::hooks::NoopStoreHooks),
        )
        .unwrap();
        let index_is_partial = || -> Option<bool> {
            reopened
                .lock_connection()
                .unwrap()
                .query_row(
                    "SELECT partial FROM pragma_index_list('sync_records')
                     WHERE name='sync_records_tombstones_hlc'",
                    [],
                    |row| row.get(0),
                )
                .optional()
                .unwrap()
        };
        assert_eq!(index_is_partial(), None);
        assert_eq!(reopened.sync_compact_at(now).unwrap(), 0);
        assert_eq!(index_is_partial(), None);

        reopened
            .sync_peer_activate("peer", "Peer", &all(), "initiator")
            .unwrap();
        let acknowledged = reopened.sync_vv().unwrap();
        reopened
            .sync_peer_progress("peer", Some(&acknowledged), 0, None)
            .unwrap();
        assert_eq!(reopened.sync_compact_at(now).unwrap(), 1);
        assert_eq!(index_is_partial(), Some(true));
        assert_eq!(reopened.sync_compact_at(now).unwrap(), 0);

        let conn = reopened.lock_connection().unwrap();
        for (key, expected) in [
            ("fixture-live", Some(false)),
            ("fixture-old", Some(true)),
            ("fixture-recent", Some(true)),
        ] {
            let deleted: Option<bool> = conn
                .query_row(
                    "SELECT deleted FROM sync_records WHERE kind=?1 AND key=?2",
                    params![KIND_NOTE, key],
                    |row| row.get(0),
                )
                .optional()
                .unwrap();
            assert_eq!(deleted, expected, "{key}");
        }
    }

    #[test]
    fn compaction_retires_acknowledged_payloads_and_keeps_convergence() {
        let (_dd, desktop) = open();
        let (_dp, phone) = open();
        let (_dh, hub) = open();
        let bm = desktop
            .create_track_bookmark("src:1", None, &track("1"), 1.0, Some("one"))
            .unwrap();
        via_hub(&desktop, &hub);
        via_hub(&phone, &hub);
        hub.sync_peer_activate("desktop", "Desktop", &all(), "responder")
            .unwrap();
        hub.sync_peer_activate("phone", "Phone", &all(), "responder")
            .unwrap();
        desktop.delete_track_bookmark(&bm.id).unwrap();
        via_hub(&desktop, &hub);
        // The phone has not seen the deletion: the hub must keep the tombstone.
        let report = |peer: &str, other: &Store| {
            hub.sync_peer_progress(peer, Some(&other.sync_vv().unwrap()), 0, None)
                .unwrap()
        };
        report("desktop", &desktop);
        report("phone", &phone);
        assert_eq!(hub.sync_compact().unwrap(), 0);
        via_hub(&phone, &hub);
        assert!(phone.get_track_bookmark(&bm.id).unwrap().is_none());
        report("desktop", &desktop);
        report("phone", &phone);
        assert_eq!(
            hub.sync_compact().unwrap(),
            0,
            "inside the 30 day Trash window"
        );
        let later = chrono::Utc::now().timestamp_millis() + 31 * 24 * 3600 * 1000;
        assert_eq!(hub.sync_compact_at(later).unwrap(), 1);
        // Everyone still agrees, and a later edit still flows.
        desktop
            .set_note("artist", "name:z", "Z", "after", None)
            .unwrap();
        via_hub(&desktop, &hub);
        via_hub(&phone, &hub);
        assert_eq!(
            phone.get_note("artist", "name:z").unwrap().unwrap().body,
            "after"
        );
        assert!(hub.get_track_bookmark(&bm.id).unwrap().is_none());
    }

    #[test]
    fn device_records_and_sealed_secrets_travel_but_only_with_their_category() {
        let (_da, a) = open();
        let (_db, b) = open();
        let me = a.sync_device_id().unwrap();
        assert!(a
            .sync_put_local(KIND_DEVICE, &me, &json!({"name":"A","pubkey":"00"}))
            .unwrap());
        assert!(a
            .sync_put_local(KIND_SEALED, "slskd/dev-b", &json!({"ct":"zz","from": me}))
            .unwrap());
        a.sync_collect().unwrap();
        let library = vec![CATEGORY_LIBRARY.to_string()];
        let (ops, _) = a.sync_ops_for(&BTreeMap::new(), &library, 100).unwrap();
        assert!(ops.iter().any(|o| o.kind == KIND_DEVICE));
        assert!(!ops.iter().any(|o| o.kind == KIND_SEALED));
        let (all_ops, _) = a.sync_ops_for(&BTreeMap::new(), &all(), 100).unwrap();
        assert_eq!(b.sync_apply(&all_ops, &library).unwrap().rejected, 1);
        assert!(b.sync_record(KIND_DEVICE, &me).unwrap().is_some());
        assert!(b.sync_record(KIND_SEALED, "slskd/dev-b").unwrap().is_none());
    }

    #[test]
    fn replaced_recordings_are_not_trash_but_real_deletions_are() {
        let (_da, a) = open();
        let (_db, b) = open();
        let radio = |id: &str| Track {
            id: format!("radio_song:{id}"),
            provider: "radio_song".into(),
            provider_id: id.into(),
            artist: "Artist".into(),
            title: format!("Song {id}"),
            ..Track::default()
        };
        a.save_library_tracks(&[radio("converted"), radio("removed")])
            .unwrap();
        settle(&a, &b);
        // The conversion notes its replacement, then the legacy entry leaves the library.
        meta_set(
            &a.lock_connection().unwrap(),
            "replaced|radio_song:converted",
            "musicbrainz:new",
        )
        .unwrap();
        a.lock_connection()
            .unwrap()
            .execute("UPDATE catalog_listings SET in_library=0 WHERE id IN ('radio_song:converted','radio_song:removed')", [])
            .unwrap();
        settle(&a, &b);
        for store in [&a, &b] {
            let labels: Vec<String> = store
                .sync_trash()
                .unwrap()
                .into_iter()
                .map(|item| item.label)
                .collect();
            assert_eq!(labels, vec!["Song removed".to_string()]);
        }
    }

    #[test]
    fn trash_restores_deleted_items_and_the_restore_syncs() {
        let (_da, a) = open();
        let (_db, b) = open();
        let bm = a
            .create_track_bookmark("src:1", None, &track("1"), 1.0, Some("keep me"))
            .unwrap();
        let pid = playlist_with(&a, &["1", "2"]);
        settle(&a, &b);
        a.delete_track_bookmark(&bm.id).unwrap();
        a.delete_collection(&pid).unwrap();
        settle(&a, &b);
        assert!(b.get_track_bookmark(&bm.id).unwrap().is_none());
        // Recoverable from the other device.
        let trash = b.sync_trash().unwrap();
        assert!(trash
            .iter()
            .any(|t| t.kind == KIND_BOOKMARK && t.label == "keep me"));
        assert!(trash
            .iter()
            .any(|t| t.kind == KIND_PLAYLIST && t.label == "Mix"));
        b.sync_restore(KIND_BOOKMARK, &bm.id).unwrap();
        b.sync_restore(KIND_PLAYLIST, &pid).unwrap();
        settle(&a, &b);
        assert_eq!(
            a.get_track_bookmark(&bm.id).unwrap().unwrap().name,
            "keep me"
        );
        assert_eq!(a.list_collections().unwrap().len(), 1);
        assert_eq!(entry_titles(&a, &pid), ["fixture:1", "fixture:2"]);
        assert!(b.sync_trash().unwrap().is_empty());
        assert!(b.sync_restore(KIND_BOOKMARK, "nope").is_err());
    }

    #[test]
    fn group_ids_are_adopted_once_and_removed_devices_are_flagged() {
        let (_da, a) = open();
        let (_db, b) = open();
        let id = a.sync_group_id().unwrap();
        assert_eq!(a.sync_group_id().unwrap(), id);
        b.sync_adopt_group(&id).unwrap();
        assert_eq!(b.sync_group_id().unwrap(), id);
        assert!(b.sync_adopt_group("other").is_err());
        a.sync_put_local(KIND_DEVICE, "dev-x", &json!({"name":"X"}))
            .unwrap();
        assert!(!a.sync_device_removed("dev-x").unwrap());
        // Only the service's removal marker (set after a signed certificate)
        // counts; a bare tombstone does not.
        a.sync_set_meta("removed:dev-x", "1").unwrap();
        assert!(a.sync_device_removed("dev-x").unwrap());
        assert!(!b.sync_device_removed("dev-x").unwrap());
    }

    #[test]
    fn probe_echo_cannot_evict_a_receipted_removal_before_verification() {
        let (_desktop_dir, desktop) = open();
        let (_hub_dir, hub) = open();
        let sender = desktop.sync_device_id().unwrap();
        let peer = hub.sync_device_id().unwrap();
        hub.sync_set_meta("member:phone", "pinned").unwrap();
        let phone = SyncOp {
            kind: KIND_DEVICE.into(),
            key: "phone".into(),
            hlc: format_hlc(1_700_000_000_000, 0, "phone"),
            origin: "phone".into(),
            delivery: None,
            base: None,
            ancestors: vec![],
            archived_text: None,
            deleted: false,
            payload: json!({}),
        };
        hub.sync_apply_with(&[phone], &all(), false).unwrap();
        let (initial, _) = hub.sync_ops_for(&BTreeMap::new(), &all(), 500).unwrap();
        desktop.sync_apply_with(&initial, &all(), false).unwrap();
        // The desktop removes the phone before it sees the hub's newer records.
        desktop
            .sync_put_local(KIND_REMOVAL, "phone", &json!({"by":sender}))
            .unwrap();
        desktop.sync_set_meta("removed:phone", "1").unwrap();
        let later = chrono::Utc::now().timestamp_millis() + 2000;
        let flood: Vec<_> = (0..MAX_DEVICE_RECORDS)
            .map(|n| {
                let id = format!("pending-{n:02}");
                SyncOp {
                    kind: KIND_DEVICE.into(),
                    key: id.clone(),
                    hlc: format_hlc(later, 0, &id),
                    origin: id,
                    delivery: None,
                    base: None,
                    ancestors: vec![],
                    archived_text: None,
                    deleted: false,
                    payload: json!({}),
                }
            })
            .collect();
        hub.sync_apply_with(&flood, &all(), false).unwrap();
        // The permissions probe downloads the flood. The first upload then
        // contains the removal followed by relayed copies of the hub's devices.
        let (probe, _) = hub
            .sync_ops_for(&desktop.sync_vv_for(&peer).unwrap(), &all(), 500)
            .unwrap();
        desktop.sync_apply_with(&probe, &all(), false).unwrap();
        let (upload, _) = desktop
            .sync_ops_for(&hub.sync_vv_for(&sender).unwrap(), &all(), 500)
            .unwrap();
        assert_eq!(upload[0].kind, KIND_REMOVAL);
        assert!(upload[1..].iter().any(|op| op.kind == KIND_DEVICE));
        hub.sync_apply_with(&upload, &all(), false).unwrap();
        let vv = hub.sync_vv_for(&sender).unwrap();
        assert!(vv.contains_key(&cursor(&sender, KIND_REMOVAL, &sender)));
        assert!(hub.sync_record(KIND_REMOVAL, "phone").unwrap().is_some());
        assert_eq!(
            hub.sync_records_of_kind(KIND_DEVICE).unwrap().len() as i64,
            MAX_DEVICE_RECORDS - 1
        );
        assert!(desktop
            .sync_ops_for_peer(&peer, &vv, &all(), 500)
            .unwrap()
            .0
            .is_empty());
    }

    #[test]
    fn a_bare_device_tombstone_is_refused_and_device_records_are_capped() {
        let (_d, a) = open();
        let now = chrono::Utc::now().timestamp_millis();
        let op = |key: String, deleted: bool| SyncOp {
            delivery: None,
            base: None,
            ancestors: vec![],
            archived_text: None,
            kind: KIND_DEVICE.into(),
            key: key.clone(),
            hlc: format_hlc(now, 0, &key),
            origin: key,
            deleted,
            payload: json!({"name": "p"}),
        };
        let out = a.sync_apply(&[op("phone".into(), true)], &all()).unwrap();
        assert_eq!((out.applied, out.rejected), (0, 1));
        // A confirmed device is never evicted; unconfirmed junk is, oldest first.
        a.sync_set_meta("member:fake-0", "k|k|0").unwrap();
        let flood: Vec<SyncOp> = (0..MAX_DEVICE_RECORDS + 10)
            .map(|i| op(format!("fake-{i}"), false))
            .collect();
        let out = a.sync_apply(&flood, &all()).unwrap();
        assert_eq!(out.rejected, 0);
        let held = a.sync_records_of_kind(KIND_DEVICE).unwrap();
        assert_eq!(held.len() as i64, MAX_DEVICE_RECORDS);
        assert!(held.iter().any(|(k, _, _)| k == "fake-0"));
        assert!(
            held.iter().any(|(k, _, _)| k == "fake-73"),
            "the newest got in"
        );
        // A verifier keeps unsigned records out entirely.
        a.set_sync_verifier(Arc::new(|_, _, _| false));
        let out = a.sync_apply(&[op("late".into(), false)], &all()).unwrap();
        assert_eq!((out.applied, out.rejected), (0, 1));
    }

    #[test]
    fn failed_saved_track_batch_preserves_per_record_recovery() {
        let (_dir, store) = open();
        store
            .lock_connection()
            .unwrap()
            .execute_batch(
                "CREATE TEMP TRIGGER reject_one_sync_track BEFORE INSERT ON main.catalog_listings
             WHEN NEW.id='fixture:blocked' BEGIN SELECT RAISE(ABORT, 'fixture rejection'); END;",
            )
            .unwrap();
        let now = chrono::Utc::now().timestamp_millis();
        let ops: Vec<_> = ["before", "blocked", "after"]
            .into_iter()
            .enumerate()
            .map(|(index, id)| {
                let track = track(id);
                SyncOp {
                    delivery: None,
                    base: None,
                    ancestors: vec![],
                    archived_text: None,
                    kind: KIND_SAVED_TRACK.into(),
                    key: track.id.clone(),
                    hlc: format_hlc(now, index as u32, "fixture-peer"),
                    origin: "fixture-peer".into(),
                    deleted: false,
                    payload: json!({"track": track}),
                }
            })
            .collect();
        let outcome = store.sync_apply_with(&ops, &all(), false).unwrap();
        assert_eq!(outcome.applied, 3);
        assert!(store.recording_is_in_library("fixture:before").unwrap());
        assert!(!store.recording_is_in_library("fixture:blocked").unwrap());
        assert!(store.recording_is_in_library("fixture:after").unwrap());
        assert_eq!(
            store.sync_unmaterialized().unwrap(),
            vec!["unmat:saved_track|fixture:blocked".to_owned()]
        );
        store
            .lock_connection()
            .unwrap()
            .execute_batch("DROP TRIGGER reject_one_sync_track")
            .unwrap();
        assert_eq!(store.sync_retry_unmaterialized().unwrap(), 0);
        assert!(store.recording_is_in_library("fixture:blocked").unwrap());
    }

    #[test]
    fn saved_tracks_sync_and_a_removal_is_held_back_while_a_playlist_uses_the_track() {
        let (_da, a) = open();
        let (_db, b) = open();
        a.save_library_tracks(&[track("s1"), track("s2")]).unwrap();
        settle(&a, &b);
        let has =
            |s: &Store, id: &str| s.recording_is_in_library(&format!("fixture:{id}")).unwrap();
        assert!(has(&b, "s1") && has(&b, "s2"));
        // b puts s2 in a playlist; a un-saves both: only s1 goes away on b.
        let pid = b.create_collection("Keep").unwrap().id;
        b.replace_playlist_entries(&pid, &[track("s2")]).unwrap();
        {
            let conn = a.lock_connection().unwrap();
            conn.execute(
                "UPDATE catalog_listings SET in_library=0 WHERE id IN ('fixture:s1','fixture:s2')",
                [],
            )
            .unwrap();
        }
        settle(&a, &b);
        assert!(!has(&b, "s1"));
        assert!(has(&b, "s2"));
    }

    fn history(store: &Store) -> Arc<Words> {
        let domain = Arc::new(Words(Default::default()));
        store.register_sync_domain(domain.clone()).unwrap();
        domain
    }

    #[test]
    fn lost_plays_are_recovered_in_bounded_batches() {
        #[derive(Default)]
        struct Plays {
            rows: std::sync::Mutex<BTreeMap<String, Value>>,
            failing: std::sync::atomic::AtomicBool,
        }
        use std::sync::atomic::Ordering::SeqCst;
        impl SyncDomain for Plays {
            fn kind(&self) -> &'static str {
                KIND_HISTORY
            }
            fn category(&self) -> &'static str {
                CATEGORY_HISTORY
            }
            fn snapshot(&self) -> std::result::Result<Vec<(String, Value)>, String> {
                Ok(self.rows.lock().unwrap().clone().into_iter().collect())
            }
            fn deletion_recorded(&self, _: &str) -> std::result::Result<Option<bool>, String> {
                Ok(Some(false))
            }
            fn apply(&self, key: &str, _: bool, p: &Value) -> std::result::Result<(), String> {
                if self.failing.load(SeqCst) {
                    return Err("busy".into());
                }
                self.rows.lock().unwrap().insert(key.into(), p.clone());
                Ok(())
            }
            fn restore(&self, records: &[(String, Value)]) -> std::result::Result<usize, String> {
                for (key, payload) in records {
                    self.apply(key, false, payload)?;
                }
                Ok(0)
            }
        }
        let (_dir, store) = open();
        let plays = Arc::new(Plays::default());
        store.register_sync_domain(plays.clone()).unwrap();
        for i in 0..250 {
            plays
                .rows
                .lock()
                .unwrap()
                .insert(format!("play{i:03}"), json!({"playedAt":"x"}));
        }
        store.sync_collect().unwrap();
        plays.rows.lock().unwrap().clear();
        plays.failing.store(true, SeqCst);
        RECOVERY.set((0, 0));
        store.sync_collect().unwrap();
        assert_eq!(RECOVERY.get(), (100, 100));
        plays.failing.store(false, SeqCst);
        RECOVERY.set((0, 0));
        store.sync_collect().unwrap();
        assert_eq!(RECOVERY.get(), (250, 100));
        assert_eq!(plays.rows.lock().unwrap().len(), 250);
    }

    #[test]
    fn category_v2_compacted_history_rejects_newly_linked_old_copy() {
        let (dir, a) = open();
        let (_db, b) = open();
        let (_dc, c) = open();
        let h = history(&a);
        history(&b);
        let old = history(&c);
        h.0.lock()
            .unwrap()
            .insert("session".into(), json!({"track":"private"}));
        a.sync_peer_activate("b", "B", &all(), "initiator").unwrap();
        push(&a, &b);
        push(&a, &c);
        h.0.lock().unwrap().clear();
        push(&a, &b);
        a.sync_peer_progress("b", Some(&b.sync_vv().unwrap()), 0, None)
            .unwrap();
        assert_eq!(a.sync_compact_at(i64::MAX).unwrap(), 1);
        drop(a);
        let a = Store::open(
            &dir.path().join("l.sqlite"),
            Arc::new(crate::hooks::NoopStoreHooks),
        )
        .unwrap();
        let h = history(&a);
        a.sync_peer_activate("c", "C", &all(), "responder").unwrap();
        let (stale, _) = c.sync_ops_for(&BTreeMap::new(), &all(), 100).unwrap();
        assert!(stale.iter().any(|op| op.key == "session" && !op.deleted));
        a.sync_apply(&stale, &all()).unwrap();
        assert!(h.0.lock().unwrap().is_empty());
        let mut restamped = stale.into_iter().find(|op| op.key == "session").unwrap();
        restamped.hlc = format_hlc(
            chrono::Utc::now().timestamp_millis() + 1000,
            0,
            &restamped.origin,
        );
        assert_eq!(a.sync_apply(&[restamped], &all()).unwrap().stale, 1);
        assert!(h.0.lock().unwrap().is_empty());
        let (out, _) = a.sync_ops_for(&c.sync_vv().unwrap(), &all(), 100).unwrap();
        assert!(out
            .iter()
            .any(|op| op.key == "session" && op.deleted && op.payload.is_null()));
        c.sync_apply(&out, &all()).unwrap();
        assert!(old.0.lock().unwrap().is_empty());
    }

    #[test]
    fn category_v2_history_first_then_library() {
        let (_da, a) = open();
        let (_db, b) = open();
        let h = history(&a);
        history(&b);
        a.set_note("artist", "name:x", "X", "older", None).unwrap();
        a.sync_collect().unwrap();
        h.0.lock().unwrap().insert("later".into(), json!({}));
        a.sync_collect().unwrap();
        let only = vec![CATEGORY_HISTORY.to_string()];
        let (ops, _) = a.sync_ops_for(&b.sync_vv().unwrap(), &only, 100).unwrap();
        assert_eq!(ops.len(), 1);
        b.sync_apply(&ops, &only).unwrap();
        assert!(b.get_note("artist", "name:x").unwrap().is_none());
        push(&a, &b);
        assert_eq!(
            b.get_note("artist", "name:x").unwrap().unwrap().body,
            "older"
        );
    }

    #[test]
    fn category_v2_late_relay_even_within_one_origin_and_kind() {
        let (_da, a) = open();
        let (_dh, hub) = open();
        let (_db, b) = open();
        for s in [&a, &hub, &b] {
            history(s);
        }
        for (i, key) in ["first", "second"].into_iter().enumerate() {
            write_record(
                &a.lock_connection().unwrap(),
                KIND_HISTORY,
                key,
                &format_hlc(1700000000000, i as u32, "a"),
                "a",
                false,
                "{}",
                &json!({}),
            )
            .unwrap();
        }
        let (ops, _) = a.sync_ops_for(&BTreeMap::new(), &all(), 100).unwrap();
        for op in ops.iter().rev() {
            // Two paths hold disjoint subsets left by a v1 exchange. Both
            // send a complete v2 page to the hub, newer HLC first.
            let (_dir, path) = open();
            history(&path);
            path.sync_apply_with(std::slice::from_ref(op), &all(), false)
                .unwrap();
            push(&path, &hub);
            push(&hub, &b);
        }
        assert!(b.sync_record(KIND_HISTORY, "first").unwrap().is_some());
        assert!(b.sync_record(KIND_HISTORY, "second").unwrap().is_some());
    }

    #[test]
    fn category_v2_history_ack_cannot_compact_a_library_deletion() {
        let (_da, a) = open();
        let (_db, b) = open();
        let h = history(&a);
        history(&b);
        a.sync_peer_activate("b", "B", &all(), "initiator").unwrap();
        a.set_note("artist", "name:x", "X", "older", None).unwrap();
        push(&a, &b);
        a.delete_note("artist", "name:x").unwrap();
        a.sync_collect().unwrap();
        h.0.lock().unwrap().insert("later".into(), json!({}));
        a.sync_collect().unwrap();
        let only = vec![CATEGORY_HISTORY.to_string()];
        let (ops, _) = a.sync_ops_for(&b.sync_vv().unwrap(), &only, 100).unwrap();
        b.sync_apply(&ops, &only).unwrap();
        a.sync_peer_progress("b", Some(&b.sync_vv().unwrap()), 0, None)
            .unwrap();
        assert_eq!(a.sync_compact_at(i64::MAX).unwrap(), 0);
        push(&a, &b);
        a.sync_peer_progress("b", Some(&b.sync_vv().unwrap()), 0, None)
            .unwrap();
        assert_eq!(a.sync_compact_at(i64::MAX).unwrap(), 1);
    }

    #[test]
    fn category_v2_migration_reoffers_unchanged_links_and_resumes_pages() {
        let (dir, a) = open();
        let (other, b) = open();
        let id = a.sync_device_id().unwrap();
        let peer = b.sync_device_id().unwrap();
        a.sync_peer_activate(&peer, "B", &all(), "initiator")
            .unwrap();
        {
            let conn = a.lock_connection().unwrap();
            // A pre-v2 database has no usable receipt, even if its legacy
            // library cursor is later than every remaining operation.
            let high = format_hlc(1_700_000_000_000, 10, &id);
            conn.execute(
                "UPDATE sync_peers SET vv=?1",
                [
                    json!({(id.clone()):high,"@library-v1":"~1",(format!("@library:{id}")):high})
                        .to_string(),
                ],
            )
            .unwrap();
            conn.execute("DELETE FROM sync_meta WHERE key='delivery-v2'", [])
                .unwrap();
            meta_set(&conn, &format!("category-replay:{peer}"), "finished|high").unwrap();
            for (n, (kind, key)) in [
                (KIND_HISTORY, "session"),
                (KIND_SETTING, "theme"),
                (KIND_PLAYBACK_SOURCE, "r|fp|provider"),
                (KIND_NOTE, "artist|name:x"),
            ]
            .into_iter()
            .enumerate()
            {
                conn.execute(
                    "INSERT INTO sync_records(kind,key,hlc,origin,deleted) VALUES(?1,?2,?3,?4,1)",
                    params![kind, key, format_hlc(1_700_000_000_000, n as u32, &id), id],
                )
                .unwrap();
            }
        }
        drop(a);
        let reopen = |dir: &tempfile::TempDir| {
            Store::open(
                &dir.path().join("l.sqlite"),
                Arc::new(crate::hooks::NoopStoreHooks),
            )
            .unwrap()
        };
        let a = reopen(&dir);
        assert!(a.sync_peer(&peer).unwrap().unwrap().vv.is_empty());
        assert!(a
            .sync_meta(&format!("category-replay:{peer}"))
            .unwrap()
            .is_none());
        assert_eq!(a.sync_pending_for(&peer).unwrap(), 4);
        assert_eq!(a.sync_compact_at(i64::MAX).unwrap(), 0);
        let page = |b: &Store| {
            a.sync_ops_for(&b.sync_vv_for(&id).unwrap(), &all(), 1)
                .unwrap()
        };
        let first = page(&b);
        assert!(first.1);
        // Losing a page cannot advance a receipt. Each stream gets
        // a turn before the missing head is offered again.
        let mut offered = BTreeSet::from([first.0[0].kind.clone()]);
        for _ in 1..4 {
            let (ops, more) = page(&b);
            assert!(more);
            assert!(offered.insert(ops[0].kind.clone()));
        }
        assert_eq!(first, page(&b));
        assert_eq!(a.sync_pending_for(&peer).unwrap(), 4);
        b.sync_apply_with(&first.0, &all(), false).unwrap();
        drop(b);
        let b = reopen(&other);
        assert_ne!(first, page(&b));
        assert!(b.sync_vv_for("other").unwrap().is_empty());
        for remaining in (0..=3).rev() {
            a.sync_peer_progress(&peer, Some(&b.sync_vv_for(&id).unwrap()), 0, None)
                .unwrap();
            assert_eq!(a.sync_pending_for(&peer).unwrap(), remaining);
            assert_eq!(a.sync_compact_at(i64::MAX).unwrap(), 1);
            let (ops, more) = page(&b);
            assert_eq!(more, remaining > 1);
            assert_eq!(b.sync_apply_with(&ops, &all(), false).unwrap().rejected, 0);
        }
    }

    #[test]
    fn category_v2_late_history_after_library_through_hub() {
        let (_da, a) = open();
        let (_dh, hub) = open();
        let (_db, b) = open();
        let h = history(&a);
        history(&hub);
        let received = history(&b);
        h.0.lock().unwrap().insert("earlier".into(), json!({}));
        a.sync_collect().unwrap();
        a.set_note("artist", "name:x", "X", "later", None).unwrap();
        a.sync_collect().unwrap();
        let only = vec![CATEGORY_LIBRARY.to_string()];
        let transfer = |categories: &[String]| {
            let ops = a
                .sync_ops_for(
                    &hub.sync_vv_for(&a.sync_device_id().unwrap()).unwrap(),
                    categories,
                    100,
                )
                .unwrap()
                .0;
            hub.sync_apply(&ops, categories).unwrap();
            push(&hub, &b);
        };
        transfer(&only);
        assert!(b.get_note("artist", "name:x").unwrap().is_some());
        assert!(received.0.lock().unwrap().is_empty());
        transfer(&all());
        assert!(received.0.lock().unwrap().contains_key("earlier"));
    }

    #[test]
    fn category_v2_rejected_op_blocks_only_its_stream_across_chunks() {
        let (_da, a) = open();
        let (_db, b) = open();
        let h = history(&a);
        history(&b);
        for i in 0..=APPLY_CHUNK {
            h.0.lock().unwrap().insert(i.to_string(), json!({}));
        }
        a.set_note("artist", "name:x", "X", "later", None).unwrap();
        a.sync_collect().unwrap();
        let id = a.sync_device_id().unwrap();
        let page = || {
            a.sync_ops_for(&b.sync_vv_for(&id).unwrap(), &all(), 1000)
                .unwrap()
                .0
        };
        let mut broken = page();
        broken
            .iter_mut()
            .find(|op| op.kind == KIND_HISTORY)
            .unwrap()
            .hlc = "invalid".into();
        assert_eq!(b.sync_apply(&broken, &all()).unwrap().rejected, 1);
        let retry = page();
        assert_eq!(retry.len(), APPLY_CHUNK + 1);
        assert!(retry.iter().all(|op| op.kind == KIND_HISTORY));
        b.sync_apply(&retry, &all()).unwrap();
        assert!(page().is_empty());
    }

    struct Words(std::sync::Mutex<BTreeMap<String, Value>>);
    impl SyncDomain for Words {
        fn kind(&self) -> &'static str {
            KIND_HISTORY
        }
        fn category(&self) -> &'static str {
            CATEGORY_HISTORY
        }
        fn snapshot(&self) -> std::result::Result<Vec<(String, Value)>, String> {
            Ok(self
                .0
                .lock()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect())
        }
        fn apply(
            &self,
            key: &str,
            deleted: bool,
            payload: &Value,
        ) -> std::result::Result<(), String> {
            let mut map = self.0.lock().unwrap();
            if deleted {
                map.remove(key);
            } else {
                map.insert(key.to_owned(), payload.clone());
            }
            Ok(())
        }
    }

    /// Audit 7: the live history keeps the first copy of a play, whatever a
    /// peer sends. The different copy must not be published again and again.
    #[test]
    fn different_copies_of_one_play_do_not_echo() {
        struct Plays(std::sync::Mutex<BTreeMap<String, Value>>);
        impl SyncDomain for Plays {
            fn kind(&self) -> &'static str {
                KIND_HISTORY
            }
            fn category(&self) -> &'static str {
                CATEGORY_HISTORY
            }
            fn snapshot(&self) -> std::result::Result<Vec<(String, Value)>, String> {
                Ok(self.0.lock().unwrap().clone().into_iter().collect())
            }
            fn apply(&self, key: &str, dead: bool, p: &Value) -> std::result::Result<(), String> {
                let mut rows = self.0.lock().unwrap();
                if dead {
                    rows.remove(key);
                } else {
                    rows.entry(key.into()).or_insert_with(|| p.clone());
                }
                Ok(())
            }
        }
        let (_da, a) = open();
        let (_db, b) = open();
        let full = json!({"playedAt":"x","provider":"local","track":{"id":"t","path":"/music/t"}});
        let sanitized = json!({"playedAt":"x","provider":"local","track":{"id":"t"}});
        let rows = |v: &Value| (0..50).map(|i| (format!("play{i}"), v.clone())).collect();
        let pa = Arc::new(Plays(std::sync::Mutex::new(rows(&full))));
        let pb = Arc::new(Plays(std::sync::Mutex::new(rows(&sanitized))));
        a.register_sync_domain(pa.clone()).unwrap();
        b.register_sync_domain(pb.clone()).unwrap();
        settle(&a, &b);
        let newest = |s: &Store| -> (String, i64) {
            s.lock_connection()
                .unwrap()
                .query_row(
                    "SELECT (SELECT max(hlc) FROM sync_records WHERE kind=?1),(SELECT max(seq) FROM sync_outbox)",
                    [KIND_HISTORY],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap()
        };
        let before = (newest(&a), newest(&b));
        for _ in 0..20 {
            assert_eq!(a.sync_collect().unwrap(), 0);
            push(&a, &b);
            assert_eq!(b.sync_collect().unwrap(), 0);
            push(&b, &a);
        }
        assert_eq!(
            before,
            (newest(&a), newest(&b)),
            "idle exchanges write nothing"
        );
        // Each device keeps its own copy, and a deletion still reaches both.
        assert_eq!(pa.0.lock().unwrap()["play0"], full);
        assert_eq!(pb.0.lock().unwrap()["play0"], sanitized);
        pa.0.lock().unwrap().remove("play0");
        settle(&a, &b);
        assert!(!pb.0.lock().unwrap().contains_key("play0"));
        assert_eq!(a.sync_collect().unwrap() + b.sync_collect().unwrap(), 0);
    }

    #[test]
    fn a_registered_domain_syncs_and_follows_its_category() {
        let (_da, a) = open();
        let (_db, b) = open();
        let da = Arc::new(Words(Default::default()));
        let db = Arc::new(Words(Default::default()));
        a.register_sync_domain(da.clone()).unwrap();
        b.register_sync_domain(db.clone()).unwrap();
        da.0.lock()
            .unwrap()
            .insert("e1".into(), json!({"playedAt":"x"}));
        db.0.lock()
            .unwrap()
            .insert("e2".into(), json!({"playedAt":"y"}));
        settle(&a, &b);
        assert!(da.0.lock().unwrap().contains_key("e2") && db.0.lock().unwrap().contains_key("e1"));
        // A link without the history category carries none of it.
        let library_only = vec![CATEGORY_LIBRARY.to_string()];
        let (ops, _) = a
            .sync_ops_for(&BTreeMap::new(), &library_only, 100)
            .unwrap();
        assert!(!ops.iter().any(|o| o.kind == KIND_HISTORY));
    }

    #[test]
    fn forged_far_future_or_overflowing_clocks_are_refused() {
        let (_d, a) = open();
        let now = chrono::Utc::now().timestamp_millis();
        let op = |hlc: String| SyncOp {
            delivery: None,
            base: None,
            ancestors: vec![],
            archived_text: None,
            kind: KIND_BOOKMARK.into(),
            key: "b".into(),
            hlc,
            origin: "x".into(),
            deleted: false,
            payload: json!({"title": "t"}),
        };
        // 23 hours ahead used to be accepted; a counter near the width limit
        // would have made this device's next clock unparseable.
        let ahead = op(format_hlc(now + 23 * 3600 * 1000, 0, "x"));
        let overflow = op(format_hlc(now, 999_999, "x"));
        let outcome = a.sync_apply(&[ahead, overflow], &all()).unwrap();
        assert_eq!(outcome.applied, 0);
        assert_eq!(outcome.rejected, 2);
        let next = a
            .sync_put_local(KIND_DEVICE, "me", &json!({"n": 1}))
            .unwrap();
        assert!(next);
        let hlc = a.sync_record(KIND_DEVICE, "me").unwrap().unwrap().0;
        let (wall, counter, _) = parse_hlc(&hlc).expect("the next local clock still parses");
        assert!(counter < 10 && wall - now < 60_000, "{hlc}");
    }

    #[test]
    fn category_v2_membership_cleanup_cannot_erase_a_deletion() {
        let (_dir, store) = open();
        let origin = "member";
        let old = format_hlc(1_700_000_000_000, 0, origin);
        let deleted = format_hlc(1_700_000_000_000, 1, origin);
        {
            let conn = store.lock_connection().unwrap();
            write_record(
                &conn,
                KIND_REMOVAL,
                "forgotten",
                &deleted,
                origin,
                true,
                "",
                &Value::Null,
            )
            .unwrap();
        }
        // Neither age-based expiry nor making room for a new member may
        // remove evidence that a certificate was withdrawn.
        store.sync_expire_unconfirmed(1_000).unwrap();
        let records: Vec<_> = (0..=MAX_DEVICE_RECORDS)
            .map(|n| {
                let key = format!("device-{n}");
                SyncOp {
                    kind: KIND_DEVICE.into(),
                    key: key.clone(),
                    origin: key.clone(),
                    hlc: format_hlc(1_700_000_000_001, 0, &key),
                    delivery: None,
                    base: None,
                    ancestors: vec![],
                    archived_text: None,
                    deleted: false,
                    payload: json!({}),
                }
            })
            .collect();
        store.sync_apply_with(&records, &all(), false).unwrap();
        assert_eq!(
            store.sync_records_of_kind(KIND_DEVICE).unwrap().len() as i64,
            MAX_DEVICE_RECORDS
        );
        let stale = SyncOp {
            delivery: None,
            base: None,
            ancestors: vec![],
            archived_text: None,
            kind: KIND_REMOVAL.into(),
            key: "forgotten".into(),
            hlc: old,
            origin: origin.into(),
            deleted: false,
            payload: json!({}),
        };
        assert_eq!(
            store
                .sync_apply_with(&[stale], &all(), false)
                .unwrap()
                .stale,
            1
        );
    }

    #[test]
    fn a_removed_device_record_cannot_be_published_back_in() {
        let (_d, a) = open();
        a.sync_put_local(KIND_DEVICE, "gone", &json!({"n": 1}))
            .unwrap();
        a.sync_delete_local(KIND_DEVICE, "gone").unwrap();
        assert!(!a
            .sync_put_local(KIND_DEVICE, "gone", &json!({"n": 2}))
            .unwrap());
    }

    #[test]
    fn a_device_record_must_come_from_that_device_and_removal_is_permanent() {
        let (_d, a) = open();
        let now = chrono::Utc::now().timestamp_millis();
        let op = |origin: &str| SyncOp {
            delivery: None,
            base: None,
            ancestors: vec![],
            archived_text: None,
            kind: KIND_DEVICE.into(),
            key: "phone".into(),
            hlc: format_hlc(now, 0, origin),
            origin: origin.into(),
            deleted: false,
            payload: json!({"name": "p"}),
        };
        assert_eq!(a.sync_apply(&[op("hub")], &all()).unwrap().rejected, 1);
        assert_eq!(a.sync_apply(&[op("phone")], &all()).unwrap().applied, 1);
        assert!(!a.sync_device_removed("phone").unwrap());
        a.sync_set_meta("removed:phone", "1").unwrap();
        // No later record clears it.
        let later = SyncOp {
            delivery: None,
            base: None,
            ancestors: vec![],
            archived_text: None,
            hlc: format_hlc(now + 1000, 0, "phone"),
            ..op("phone")
        };
        a.sync_apply(&[later], &all()).unwrap();
        assert!(a.sync_device_removed("phone").unwrap());
    }

    #[test]
    fn a_peer_cannot_acknowledge_clocks_from_the_future() {
        let (_d, a) = open();
        a.sync_peer_activate("p", "P", &all(), "initiator").unwrap();
        a.set_note("artist", "name:x", "X", "text", None).unwrap();
        a.sync_collect().unwrap();
        let id = a.sync_device_id().unwrap();
        let mut vv = a.sync_vv().unwrap();
        let key = cursor(&id, KIND_NOTE, &id);
        vv.insert(key.clone(), i64::MAX.to_string());
        a.sync_peer_progress("p", Some(&vv), 0, None).unwrap();
        assert!(!a.sync_peer("p").unwrap().unwrap().vv.contains_key(&key));
        assert_eq!(a.sync_pending_for("p").unwrap(), 1);
    }

    #[test]
    fn paged_ops_skip_known_and_disallowed_rows_without_fetching_payloads() {
        let (_d, store) = open();
        let now = chrono::Utc::now().timestamp_millis() - 5_000;
        {
            let conn = store.lock_connection().unwrap();
            let seed = |origin: &str, offset: i64, kind: &str, key: &str| {
                let hlc = format_hlc(now + offset, 0, origin);
                let payload = if kind == KIND_SEALED {
                    json!({"from": origin, "secret": "fixture-example-not-part-of-this-link"})
                } else {
                    json!({"name": key})
                };
                write_record(
                    &conn,
                    kind,
                    key,
                    &hlc,
                    origin,
                    false,
                    &fingerprint(kind, &payload),
                    &payload,
                )
                .unwrap();
                hlc
            };
            let seed_skipped = |origin: &str, offset: i64, kind: &str, key: &str| {
                let hlc = format_hlc(now + offset, 0, origin);
                conn.execute(
                    "INSERT INTO sync_records(kind,key,hlc,origin,deleted,fp,payload) VALUES(?1,?2,?3,?4,0,'',X'FF')",
                    params![kind, key, hlc, origin],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO sync_outbox(kind,key,origin,stream) VALUES(?1,?2,?3,?1)",
                    params![kind, key, origin],
                )
                .unwrap();
                hlc
            };
            seed_skipped("seen", 0, KIND_BOOKMARK, "known");
            seed_skipped("private", 1, KIND_SEALED, "excluded");
            seed("first", 2, KIND_BOOKMARK, "page-one");
            seed("second", 3, KIND_BOOKMARK, "page-two");
        }

        let categories = vec![CATEGORY_LIBRARY.to_owned()];
        let id = store.sync_device_id().unwrap();
        let vv = store.sync_vv().unwrap();
        let seen = cursor(&id, KIND_BOOKMARK, "seen");
        let peer_vv = BTreeMap::from([(seen.clone(), vv[&seen].clone())]);
        let (first, more) = store.sync_ops_for(&peer_vv, &categories, 1).unwrap();
        assert_eq!(
            first.iter().map(|op| op.key.as_str()).collect::<Vec<_>>(),
            vec!["page-one"]
        );
        assert!(more);

        let mut next_vv = peer_vv;
        let key = cursor(&id, KIND_BOOKMARK, "first");
        next_vv.insert(key.clone(), vv[&key].clone());
        let (second, more) = store.sync_ops_for(&next_vv, &categories, 1).unwrap();
        assert_eq!(
            second.iter().map(|op| op.key.as_str()).collect::<Vec<_>>(),
            vec!["page-two"]
        );
        assert!(!more);
    }

    #[test]
    fn a_record_that_cannot_be_written_is_kept_and_never_becomes_a_deletion() {
        let (_d, a) = open();
        let pid = a.create_collection("Mix").unwrap().id;
        a.sync_collect().unwrap();
        let now = chrono::Utc::now().timestamp_millis();
        let key = format!("{pid}/e1");
        let bad = SyncOp {
            delivery: None,
            base: None,
            ancestors: vec![],
            archived_text: None,
            kind: KIND_ENTRY.into(),
            key: key.clone(),
            hlc: format_hlc(now, 0, "other"),
            origin: "other".into(),
            deleted: false,
            payload: json!({"track": 5, "pos": "a"}),
        };
        a.sync_apply(&[bad], &all()).unwrap();
        a.sync_collect().unwrap();
        let ops = a.sync_ops_for(&BTreeMap::new(), &all(), 1000).unwrap().0;
        assert!(ops
            .iter()
            .any(|o| o.kind == KIND_ENTRY && o.key == key && !o.deleted));
        assert_eq!(a.sync_unmaterialized().unwrap().len(), 1);
        assert_eq!(a.sync_unapplied_changes().unwrap(), 1);
    }

    #[test]
    fn an_applied_page_says_which_open_pages_it_changed() {
        let (_da, a) = open();
        let (_db, b) = open();
        let pid = a.create_collection("List").unwrap().id;
        a.replace_playlist_entries(&pid, &[track("one")]).unwrap();
        a.sync_collect().unwrap();
        let ops = a
            .sync_ops_for(&b.sync_vv().unwrap(), &all(), 1000)
            .unwrap()
            .0;
        let first = b.sync_apply(&ops, &all()).unwrap();
        assert!(first.shown.library && !first.shown.history, "{first:?}");
        // The same page again, as after a lost reply, changes nothing.
        assert!(!b.sync_apply(&ops, &all()).unwrap().shown.any());
        a.replace_playlist_entries(&pid, &[track("one"), track("two")])
            .unwrap();
        a.sync_collect().unwrap();
        let ops = a
            .sync_ops_for(&b.sync_vv().unwrap(), &all(), 1000)
            .unwrap()
            .0;
        let entry: Vec<_> = ops.into_iter().filter(|o| o.kind == KIND_ENTRY).collect();
        assert!(!entry.is_empty());
        assert!(b.sync_apply(&entry, &all()).unwrap().shown.library);
    }

    #[test]
    fn rr4_delete_recreate_and_restore_reject_relay() {
        let (_da, a) = open();
        let (_db, b) = open();
        let bm = a
            .create_track_bookmark("src:1", None, &track("1"), 1.0, Some("Intro"))
            .unwrap();
        a.update_track_bookmark(&bm.id, "Intro", "old").unwrap();
        a.set_note("artist", "name:x", "X", "old", None).unwrap();
        a.sync_collect().unwrap();
        let (old, _) = a.sync_ops_for(&BTreeMap::new(), &all(), 100).unwrap();
        b.sync_apply(&old, &all()).unwrap();
        b.delete_note("artist", "name:x").unwrap();
        b.delete_track_bookmark(&bm.id).unwrap();
        b.sync_collect().unwrap();
        let tomb = b
            .sync_ops_for(&BTreeMap::new(), &all(), 100)
            .unwrap()
            .0
            .into_iter()
            .find(|o| o.kind == KIND_BOOKMARK && o.deleted)
            .unwrap();
        b.sync_restore(KIND_BOOKMARK, &bm.id).unwrap();
        assert_eq!(
            lineage(&b.lock_connection().unwrap(), KIND_BOOKMARK, &bm.id)
                .unwrap()
                .first(),
            Some(&tomb.hlc)
        );
        b.update_track_bookmark(&bm.id, "Intro", "new").unwrap();
        b.set_note("artist", "name:x", "X", "new", None).unwrap();
        b.sync_collect().unwrap();
        b.sync_apply(&old, &all()).unwrap();
        assert_eq!(b.get_note("artist", "name:x").unwrap().unwrap().body, "new");
        assert_eq!(b.get_track_bookmark(&bm.id).unwrap().unwrap().note, "new");
        assert_eq!(b.sync_conflict_log(10).unwrap().0, 0);
    }

    #[test]
    fn rr4_oversized_legacy_deletion_keeps_delivery_moving() {
        let (_d, a) = open();
        a.set_note("artist", "name:x", "X", "old", None).unwrap();
        a.sync_collect().unwrap();
        a.lock_connection()
            .unwrap()
            .execute(
                "UPDATE sync_records SET payload=? WHERE kind=?",
                params![
                    json!({"body":"x".repeat(MAX_PAYLOAD_BYTES)}).to_string(),
                    KIND_NOTE
                ],
            )
            .unwrap();
        a.delete_note("artist", "name:x").unwrap();
        a.set_note("artist", "name:y", "Y", "new", None).unwrap();
        a.sync_collect().unwrap();
        let (ops, _) = a.sync_ops_for(&BTreeMap::new(), &all(), 100).unwrap();
        assert!(ops
            .iter()
            .any(|o| o.kind == KIND_NOTE && o.deleted && o.payload.is_null()));
        assert!(ops
            .iter()
            .any(|o| o.kind == KIND_NOTE && !o.deleted && o.payload["body"] == "new"));
    }

    #[test]
    fn rr4_legacy_history_private_on_send_and_without_peers() {
        let (_d, a) = open();
        {
            let conn = a.lock_connection().unwrap();
            write_record(
                &conn,
                KIND_HISTORY,
                "session",
                &format_hlc(1, 0, "peer"),
                "peer",
                true,
                "",
                &Value::Null,
            )
            .unwrap();
            conn.execute(
                "UPDATE sync_records SET payload=? WHERE kind=?",
                params![json!({"track":"private"}).to_string(), KIND_HISTORY],
            )
            .unwrap();
        }
        let (ops, _) = a.sync_ops_for(&BTreeMap::new(), &all(), 100).unwrap();
        assert!(ops
            .iter()
            .find(|o| o.kind == KIND_HISTORY)
            .unwrap()
            .payload
            .is_null());
        initialize(&a.lock_connection().unwrap()).unwrap();
        let raw: String = a
            .lock_connection()
            .unwrap()
            .query_row(
                "SELECT payload FROM sync_records WHERE kind=?",
                [KIND_HISTORY],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(raw, "null");
    }

    #[test]
    fn rr4_history_scrub_resumes_without_peers() {
        let (_d, a) = open();
        {
            let conn = a.lock_connection().unwrap();
            conn.execute(
                "WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<2001)
                 INSERT INTO sync_records(kind,key,hlc,origin,deleted,payload)
                 SELECT ?1,printf('%05d',i),'old','peer',1,'{}' FROM ids",
                [KIND_HISTORY],
            )
            .unwrap();
        }
        let remaining = || {
            a.lock_connection().unwrap().query_row(
            "SELECT count(*) FROM sync_records WHERE kind=? AND deleted=1 AND payload<>'null'",
            [KIND_HISTORY],|r|r.get::<_,i64>(0)).unwrap()
        };
        a.sync_compact().unwrap();
        assert_eq!(remaining(), 1);
        a.sync_compact().unwrap();
        assert_eq!(remaining(), 0);

        // Once the pass is complete, further exchanges that day write nothing.
        a.sync_compact().unwrap();
        let writes = || {
            a.lock_connection()
                .unwrap()
                .query_row("SELECT total_changes()", [], |r| r.get::<_, i64>(0))
                .unwrap()
        };
        let before = writes();
        for _ in 0..3 {
            a.sync_compact().unwrap();
        }
        assert_eq!(writes(), before);
    }

    #[test]
    fn final_note_edit_after_first_page() {
        let (_da, a) = open();
        let (_db, b) = open();
        for (receiver, sender, recover) in [(&a, &b, false), (&b, &a, true)] {
            let key = if recover { "name:y" } else { "name:x" };
            receiver
                .set_note("artist", key, "X", "original", None)
                .unwrap();
            settle(receiver, sender);
            sender.set_note("artist", key, "X", "remote", None).unwrap();
            sender
                .set_note("artist", "name:first", "First", key, None)
                .unwrap();
            sender.sync_collect().unwrap();
            let (ops, _) = sender
                .sync_ops_for(&receiver.sync_vv().unwrap(), &all(), 100)
                .unwrap();
            let (later, first): (Vec<_>, Vec<_>) = ops
                .into_iter()
                .partition(|op| op.key == format!("artist|{key}"));
            assert!(!first.is_empty());
            receiver.sync_apply(&first, &all()).unwrap();
            receiver
                .set_note("artist", key, "X", "local", None)
                .unwrap();
            let (_, touched) = receiver.sync_apply_records(&later, &all(), false).unwrap();
            if recover {
                assert_eq!(receiver.sync_retry_unmaterialized().unwrap(), 0);
            } else {
                receiver.sync_materialize(&touched).unwrap();
            }
            settle(receiver, sender);
            for store in [receiver, sender] {
                let body = store.get_note("artist", key).unwrap().unwrap().body;
                assert!(body.contains("local") && body.contains("remote"), "{body}");
            }
        }
    }

    #[test]
    fn final_bookmark_late_changes() {
        for case in [
            "page",
            "rename",
            "delete",
            "incoming-delete",
            "page-delete",
            "interrupt",
        ] {
            let (dir, a) = open();
            let (_db, b) = open();
            let id = a
                .create_track_bookmark("src:1", None, &track("1"), 2., Some("original"))
                .unwrap()
                .id;
            settle(&a, &b);
            a.sync_collect().unwrap();
            if case.contains("delete") && case != "delete" {
                b.delete_track_bookmark(&id).unwrap();
            } else {
                b.update_track_bookmark(&id, "remote name", "remote text")
                    .unwrap();
            }
            b.sync_collect().unwrap();
            let (ops, _) = b.sync_ops_for(&a.sync_vv().unwrap(), &all(), 100).unwrap();
            if case.starts_with("page") {
                a.update_track_bookmark(&id, "local name", "local text")
                    .unwrap();
            }
            a.sync_apply_records(&ops, &all(), false).unwrap();
            match case {
                "delete" => {
                    a.delete_track_bookmark(&id).unwrap();
                }
                "rename" => {
                    a.update_track_bookmark(&id, "local name", "").unwrap();
                }
                "page" | "page-delete" => {}
                _ => {
                    a.update_track_bookmark(&id, "local name", "local text")
                        .unwrap();
                }
            }
            if case == "interrupt" {
                a.lock_connection().unwrap().execute_batch("CREATE TEMP TRIGGER interrupt BEFORE DELETE ON sync_meta WHEN old.key LIKE 'unmat:bookmark|%' BEGIN SELECT RAISE(ABORT,'interrupted'); END;").unwrap();
                a.sync_retry_unmaterialized().unwrap_err();
                assert_eq!(
                    a.get_track_bookmark(&id).unwrap().unwrap().note,
                    "local text"
                );
                assert_eq!(a.sync_conflict_log(10).unwrap().0, 0);
            }
            drop(a);
            let a = Store::open(
                &dir.path().join("l.sqlite"),
                Arc::new(crate::hooks::NoopStoreHooks),
            )
            .unwrap();
            assert_eq!(a.sync_retry_unmaterialized().unwrap(), 0);
            settle(&a, &b);
            for s in [&a, &b] {
                let row = s.get_track_bookmark(&id).unwrap();
                if case == "delete" {
                    assert!(row.is_none());
                    continue;
                }
                let row = row.unwrap();
                assert_eq!(row.name, "local name", "{case}");
                if case != "rename" {
                    assert!(row.note.contains("local text"), "{case}");
                }
                if !case.contains("delete") {
                    assert!(
                        row.note.contains("remote text") && row.note.contains("remote name"),
                        "{case}: {}",
                        row.note
                    );
                }
            }
        }
    }

    #[test]
    fn rr8_archive_replay_respects_serialized_byte_boundary() {
        let (_da, a) = open();
        let (_db, b) = open();
        let id = a
            .create_track_bookmark("src:1", None, &track("1"), 2., Some("intro"))
            .unwrap()
            .id;
        push(&a, &b);
        let exact = "x".repeat(MAX_PAYLOAD_BYTES - 2);
        let over = "x".repeat(MAX_PAYLOAD_BYTES);
        let escaped = "\"\\é".repeat(MAX_PAYLOAD_BYTES / 6 + 1);
        assert_eq!(serde_json::to_vec(&exact).unwrap().len(), 262_144);
        assert_eq!(serde_json::to_vec(&over).unwrap().len(), 262_146);
        assert!(escaped.len() < MAX_PAYLOAD_BYTES);
        assert!(serde_json::to_vec(&escaped).unwrap().len() > MAX_PAYLOAD_BYTES);
        {
            let conn = a.lock_connection().unwrap();
            // An already queued archive and two local-only edits awaiting backfill.
            conn.execute_batch("DROP TRIGGER IF EXISTS sync_limit_archive")
                .unwrap();
            conn.execute(
                "INSERT INTO sync_text_versions VALUES('bookmark',?1,?2)",
                params![id, over],
            )
            .unwrap();
            conn.execute_batch(
                "DROP TRIGGER sync_local_archive;
                DELETE FROM sync_meta WHERE key='archive-replay-v4'",
            )
            .unwrap();
            for text in [&escaped, &exact] {
                conn.execute(
                    "INSERT INTO sync_text_versions VALUES('bookmark',?1,?2)",
                    params![id, text],
                )
                .unwrap();
            }
            initialize(&conn).unwrap();
        }
        let (ops, more) = a.sync_ops_for(&b.sync_vv().unwrap(), &all(), 100).unwrap();
        assert!(!more);
        assert_eq!(ops.len(), 1);
        assert!(ops[0].archived_text.as_ref() == Some(&exact));
        assert_eq!(b.sync_apply(&ops, &all()).unwrap().rejected, 0);
        assert!(a.sync_delivery_warning("b").unwrap().is_some());
        assert_eq!(
            a.lock_connection()
                .unwrap()
                .query_row(
                    "SELECT count(*) FROM sync_text_versions WHERE local_key=?1",
                    [id],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            3
        );
    }

    #[test]
    fn rr8_legacy_edit_keeps_original_and_acknowledges_later_notes() {
        let (_da, a) = open();
        let (_db, b) = open();
        a.set_note("artist", "name:x", "X", "initial", None)
            .unwrap();
        push(&a, &b);
        let old = "x".repeat(MAX_PAYLOAD_BYTES);
        a.lock_connection()
            .unwrap()
            .execute("UPDATE notes SET body=?1", [&old])
            .unwrap();
        let edited = a.set_note("artist", "name:x", "X", "edited", None).unwrap();
        a.sync_collect().unwrap();
        a.set_note("artist", "name:y", "Y", "later", None).unwrap();
        a.sync_collect().unwrap();
        let page = || a.sync_ops_for(&b.sync_vv().unwrap(), &all(), 1).unwrap().0;
        for key in ["artist|name:x", "artist|name:y"] {
            let ops = page();
            assert_eq!(ops.len(), 1);
            assert_eq!(ops[0].key, key);
            assert!(ops[0].archived_text.is_none());
            assert_eq!(b.sync_apply(&ops, &all()).unwrap().rejected, 0);
        }
        assert!(page().is_empty());
        assert_eq!(
            b.get_note("artist", "name:y").unwrap().unwrap().body,
            "later"
        );
        assert!(a.conflict_version(KIND_NOTE, &edited.id, 0).unwrap() == Some(old));
        assert!(a.sync_delivery_warning("b").unwrap().is_some());
    }

    #[test]
    fn final_legacy_overflow_is_archived_on_edit() {
        let (_dir, s) = open();
        s.set_note("artist", "name:x", "X", "initial", None)
            .unwrap();
        let id = s
            .create_track_bookmark("src:1", None, &track("1"), 2., Some("intro"))
            .unwrap()
            .id;
        let old = "text".repeat(2100);
        {
            let conn = s.lock_connection().unwrap();
            conn.execute("UPDATE notes SET body=?1", [&old]).unwrap();
            conn.execute("UPDATE track_bookmarks SET note=?1", [&old])
                .unwrap();
        }
        let edited = s.set_note("artist", "name:x", "X", "edited", None).unwrap();
        let renamed = s.update_track_bookmark(&id, "new", "edited").unwrap();
        assert_eq!((edited.conflict_count, renamed.conflict_count), (1, 1));
        let (_db, b) = open();
        push(&s, &b);
        let remote = b.get_note("artist", "name:x").unwrap().unwrap();
        for (domain, key) in [(KIND_NOTE, &remote.id), (KIND_BOOKMARK, &id)] {
            assert_eq!(
                b.conflict_version(domain, key, 0).unwrap(),
                Some(old.clone())
            );
        }
        for (domain, id) in [(KIND_NOTE, edited.id), (KIND_BOOKMARK, id)] {
            assert_eq!(
                s.conflict_version(domain, &id, 0).unwrap(),
                Some(old.clone())
            );
        }
    }

    #[test]
    fn rr7_upgrade_replays_pre4_archive_receipts_once() {
        let (_da, a) = open();
        let (_db, b) = open();
        a.set_note("artist", "name:x", "X", "current", None)
            .unwrap();
        a.sync_collect().unwrap();
        Store::save_wire_version(
            &a.lock_connection().unwrap(),
            KIND_NOTE,
            "artist|name:x",
            "lost",
        )
        .unwrap();
        let page = || {
            a.sync_ops_for(&b.sync_vv().unwrap(), &all(), 100)
                .unwrap()
                .0
        };
        let mut legacy = page();
        assert!(legacy.iter().any(|op| op.archived_text.is_some()));
        for op in &mut legacy {
            op.archived_text = None;
        }
        b.sync_apply(&legacy, &all()).unwrap();
        assert!(page().is_empty());
        {
            let conn = a.lock_connection().unwrap();
            // A pre-4 edit after the original backfill only populated local history.
            conn.execute_batch(
                "DROP TRIGGER IF EXISTS sync_local_archive;
                INSERT INTO sync_entry_ids VALUES('p','occ','entry');
                INSERT INTO sync_text_versions VALUES('note','playlist_entry|p/occ','local only');",
            )
            .unwrap();
            conn.execute("DELETE FROM sync_meta WHERE key='archive-replay-v4'", [])
                .unwrap();
            initialize(&conn).unwrap();
        }
        let mapped: String = a
            .lock_connection()
            .unwrap()
            .query_row(
                "SELECT wire_key FROM sync_wire_versions WHERE content='local only'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(mapped, "playlist_entry|p/entry");
        let replay = page();
        assert_eq!(replay.len(), 1);
        assert_eq!(replay[0].archived_text.as_deref(), Some("lost"));
        b.sync_apply(&replay, &all()).unwrap();
        initialize(&a.lock_connection().unwrap()).unwrap();
        assert!(page().is_empty());
        let (_dc, c) = open();
        push(&b, &c);
        let note = c.get_note("artist", "name:x").unwrap().unwrap();
        assert_eq!(
            c.conflict_version(KIND_NOTE, &note.id, 0)
                .unwrap()
                .as_deref(),
            Some("lost")
        );
    }

    #[test]
    fn rr6_history_is_lazy() {
        let (_dir, s) = open();
        let id = s
            .set_note("artist", "name:x", "X", "body", None)
            .unwrap()
            .id;
        for i in 0..12 {
            s.lock_connection()
                .unwrap()
                .execute(
                    "INSERT INTO sync_text_versions VALUES('note','artist|name:x',?1)",
                    [format!("{i:02}")],
                )
                .unwrap();
        }
        let note = serde_json::to_value(s.get_note("artist", "name:x").unwrap().unwrap()).unwrap();
        assert!(note.get("conflictTexts").is_none());
        assert_eq!(note["conflictCount"], 12);
        for i in 0..12 {
            assert_eq!(
                s.conflict_version(KIND_NOTE, &id, i).unwrap(),
                Some(format!("{i:02}"))
            );
        }
        assert_eq!(s.conflict_version(KIND_NOTE, &id, 12).unwrap(), None);
    }

    #[test]
    fn rr6_restore_recreation() {
        for interrupted in [false, true] {
            let (_da, a) = open();
            let (_db, b) = open();
            let save = |text| a.set_note("artist", "name:x", "X", text, None).unwrap();
            save("old");
            settle(&a, &b);
            a.delete_note("artist", "name:x").unwrap();
            settle(&a, &b);
            if interrupted {
                a.lock_connection().unwrap().execute_batch("CREATE TEMP TRIGGER interrupt BEFORE INSERT ON notes BEGIN SELECT RAISE(ABORT,'interrupted'); END;").unwrap();
                let _ = a.sync_restore(KIND_NOTE, "artist|name:x");
                a.lock_connection()
                    .unwrap()
                    .execute_batch("DROP TRIGGER interrupt")
                    .unwrap();
                assert!(a.sync_meta("unmat:note|artist|name:x").unwrap().is_some());
                save("recreated");
            } else {
                save("recreated");
                assert!(a.sync_restore(KIND_NOTE, "artist|name:x").is_err());
            }
            a.sync_retry_unmaterialized().unwrap();
            settle(&a, &b);
            for peer in [&a, &b] {
                let body = peer.get_note("artist", "name:x").unwrap().unwrap().body;
                assert!(body.contains("recreated"));
                if interrupted {
                    assert!(body.contains("old"));
                }
            }
        }
    }

    #[test]
    fn rr6_unresolved_overflow() {
        let (_dir, s) = open();
        let conn = s.lock_connection().unwrap();
        let key = "playlist_entry|p/e";
        let mut p = json!({"kind":"playlist_entry","key":"p/e","body":"w".repeat(8000),"label":"x".repeat(MAX_PAYLOAD_BYTES-9000)});
        Store::append_conflict_text(&conn, KIND_NOTE, key, &mut p, &"l".repeat(8000), "remote")
            .unwrap();
        assert!(p.get("conflictTexts").is_none());
        conn.execute("INSERT INTO sync_entry_ids VALUES('p','o','e')", [])
            .unwrap();
        Store::archive_versions(&conn, KIND_NOTE, key, &p).unwrap();
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM sync_text_versions WHERE local_key='playlist_entry|p/o'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            2
        );
    }

    #[test]
    fn rr6_edit_before_relay() {
        let (_da, a) = open();
        let (_db, b) = open();
        let (_dh, hub) = open();
        let (_dc, c) = open();
        let id = a
            .create_track_bookmark("src:1", None, &track("1"), 2., Some("intro"))
            .unwrap()
            .id;
        settle(&a, &b);
        for (s, ch) in [(&a, "a"), (&b, "b")] {
            s.set_note("artist", "name:x", "X", &ch.repeat(8000), None)
                .unwrap();
            s.update_track_bookmark(&id, "intro", &ch.repeat(4000))
                .unwrap();
            s.sync_collect().unwrap();
        }
        push(&b, &a);
        for (s, to, edit) in [(&a, &hub, "edited"), (&hub, &c, "again")] {
            s.set_note("artist", "name:x", "X", edit, None).unwrap();
            s.update_track_bookmark(&id, "intro", edit).unwrap();
            for _ in 0..10 {
                push(s, to);
            }
        }
        let conn = c.lock_connection().unwrap();
        for (domain, n) in [(KIND_NOTE, 8000), (KIND_BOOKMARK, 4000)] {
            for ch in ["a", "b"] {
                assert_eq!(
                    conn.query_row(
                        "SELECT COUNT(*) FROM sync_text_versions WHERE domain=?1 AND content=?2",
                        params![domain, ch.repeat(n)],
                        |r| r.get::<_, i64>(0)
                    )
                    .unwrap(),
                    1
                );
            }
        }
    }

    #[test]
    fn final_overflow_survives_edit() {
        let (_da, a) = open();
        let (_db, b) = open();
        let id = a
            .create_track_bookmark("src:1", None, &track("1"), 2., Some("intro"))
            .unwrap()
            .id;
        settle(&a, &b);
        for (s, c) in [(&a, "α"), (&b, "β")] {
            s.set_note("artist", "name:x", "X", &c.repeat(8000), None)
                .unwrap();
            s.update_track_bookmark(&id, "intro", &c.repeat(4000))
                .unwrap();
            s.sync_collect().unwrap();
        }
        push(&b, &a);
        let note = a.get_note("artist", "name:x").unwrap().unwrap();
        let bm = a.get_track_bookmark(&id).unwrap().unwrap();
        assert_eq!(note.body.chars().count(), 8000);
        assert_eq!(bm.note.chars().count(), 4000);
        settle(&a, &b);
        for peer in [&a, &b] {
            let note = peer.get_note("artist", "name:x").unwrap().unwrap();
            let bm = peer.get_track_bookmark(&id).unwrap().unwrap();
            assert_eq!((note.conflict_count, bm.conflict_count), (2, 2));
            for (domain, id, n) in [(KIND_NOTE, note.id, 8000), (KIND_BOOKMARK, bm.id, 4000)] {
                for (i, ch) in [(0, "α"), (1, "β")] {
                    assert_eq!(
                        peer.conflict_version(domain, &id, i).unwrap(),
                        Some(ch.repeat(n))
                    );
                }
            }
        }
        assert!(a
            .set_note("artist", "name:x", "X", &"z".repeat(8001), None)
            .is_err());
        assert!(a
            .update_track_bookmark(&id, "intro", &"z".repeat(4001))
            .is_err());
        let edited = a.set_note("artist", "name:x", "X", "edited", None).unwrap();
        let renamed = a.update_track_bookmark(&id, "renamed", "changed").unwrap();
        assert_eq!((edited.conflict_count, renamed.conflict_count), (2, 2));
        for (domain, id, n) in [
            (KIND_NOTE, edited.id, 8000),
            (KIND_BOOKMARK, renamed.id, 4000),
        ] {
            for (i, ch) in [(0, "α"), (1, "β")] {
                assert_eq!(
                    a.conflict_version(domain, &id, i).unwrap(),
                    Some(ch.repeat(n))
                );
            }
        }
    }

    #[test]
    fn rr4_pending_note_deletion_survives_recovery() {
        let (_da, a) = open();
        let (_db, b) = open();
        a.set_note("artist", "name:x", "X", "first", None).unwrap();
        settle(&a, &b);
        b.set_note("artist", "name:x", "X", "second", None).unwrap();
        b.sync_collect().unwrap();
        let (ops, _) = b.sync_ops_for(&a.sync_vv().unwrap(), &all(), 100).unwrap();
        a.sync_apply_records(&ops, &all(), false).unwrap();
        assert!(a.delete_note("artist", "name:x").unwrap());
        assert_eq!(a.sync_retry_unmaterialized().unwrap(), 0);
        assert!(a.get_note("artist", "name:x").unwrap().is_none());
        let (out, _) = a.sync_ops_for(&BTreeMap::new(), &all(), 100).unwrap();
        assert!(out.iter().any(|o| o.kind == KIND_NOTE
            && o.deleted
            && o.base.as_ref() == Some(&ops.iter().find(|op| op.kind == KIND_NOTE).unwrap().hlc)
            && o.hlc > ops.iter().find(|op| op.kind == KIND_NOTE).unwrap().hlc));
        settle(&a, &b);
        assert!(b.get_note("artist", "name:x").unwrap().is_none());
    }

    #[test]
    fn rr3_assignment_marker_commits_with_receipt() {
        let (_d, a) = open();
        let op = SyncOp {
            delivery: Some(("peer".into(), 1)),
            base: None,
            ancestors: vec![],
            archived_text: None,
            kind: KIND_PLAYLIST_SECTION_ASSIGNMENT.into(),
            key: "playlist/entry".into(),
            origin: "peer".into(),
            hlc: format_hlc(123, 1, "peer"),
            deleted: false,
            payload: json!({"sectionId":null}),
        };
        assert_eq!(
            a.sync_apply_records(&[op], &all(), false)
                .unwrap()
                .0
                .applied,
            1
        );
        assert!(!a.sync_vv().unwrap().is_empty());
        assert!(a
            .sync_meta("unmat:section-assignments|playlist")
            .unwrap()
            .is_some());
        assert_eq!(a.sync_retry_unmaterialized().unwrap(), 0);
    }

    #[test]
    fn rr3_history_tombstone_is_private_before_compaction() {
        let (_da, a) = open();
        let (_db, b) = open();
        let h = history(&a);
        history(&b);
        h.0.lock()
            .unwrap()
            .insert("session".into(), json!({"track":"private"}));
        push(&a, &b);
        h.0.lock().unwrap().clear();
        a.sync_collect().unwrap();
        let tomb = |s: &Store| {
            s.sync_ops_for(&BTreeMap::new(), &all(), 100)
                .unwrap()
                .0
                .into_iter()
                .find(|o| o.key == "session" && o.deleted)
                .unwrap()
        };
        let mut op = tomb(&a);
        assert!(op.payload.is_null());
        op.payload = json!({"track":"legacy"});
        b.sync_apply(&[op], &all()).unwrap();
        assert!(tomb(&b).payload.is_null());
    }

    #[test]
    fn rr3_compact_resumes_after_bounded_batch() {
        let (_d, a) = open();
        a.sync_peer_activate("b", "B", &[CATEGORY_LIBRARY.into()], "initiator")
            .unwrap();
        {
            let mut conn = a.lock_connection().unwrap();
            let tx = conn.transaction().unwrap();
            for i in 0..2001 {
                write_record(
                    &tx,
                    KIND_HISTORY,
                    &i.to_string(),
                    &format_hlc(1, i, "peer"),
                    "peer",
                    true,
                    "",
                    &Value::Null,
                )
                .unwrap();
            }
            tx.commit().unwrap();
        }
        assert_eq!(a.sync_compact_at(i64::MAX).unwrap(), 2000);
        assert_eq!(a.sync_compact_at(i64::MAX).unwrap(), 1);
        assert_eq!(a.sync_compact_at(i64::MAX).unwrap(), 0);
    }
    #[test]
    fn rr3_collection_never_decodes_compacted_keys() {
        let (_d, a) = open();
        history(&a);
        // Non-UTF8 sentinel makes an accidental String decode fail.
        a.lock_connection().unwrap().execute("INSERT INTO sync_records(kind,key,hlc,origin,deleted,fp) VALUES(?1,CAST(X'FF' AS TEXT),'old','peer',1,'compacted')",[KIND_HISTORY]).unwrap();
        a.sync_collect().unwrap();
    }

    #[test]
    fn rr5_legacy_window_only_covers_observed_authors() {
        let (_d, s) = open();
        let conn = s.lock_connection().unwrap();
        let clocks: Vec<_> = (10..42).map(|n| format_hlc(n, 0, "b")).collect();
        meta_set(&conn, &base_meta_key(KIND_NOTE, "x"), &clocks[31]).unwrap();
        meta_set(
            &conn,
            "ancestors|note|x",
            &serde_json::to_string(&clocks[..31]).unwrap(),
        )
        .unwrap();
        let context = lineage(&conn, KIND_NOTE, "x").unwrap();
        assert!(!covers_clock(&context, &format_hlc(1, 0, "a")));
        assert!(covers_clock(&context, &format_hlc(1, 0, "b")));
        assert!(!covers_clock(&context, &format_hlc(42, 0, "b")));
        assert_eq!(context, [clocks[31].clone()]);
    }

    #[test]
    fn rr5_offline_edits_survive_in_both_directions_and_through_relay() {
        for recreate in [false, true] {
            let (_da, a) = open();
            let (_db, b) = open();
            let (_dh, hub) = open();
            a.save_track(&track("1")).unwrap();
            let bm = a
                .create_track_bookmark("src:1", None, &track("1"), 12.0, Some("Intro"))
                .unwrap();
            let edit = |s: &Store, text: &str| {
                s.set_note("artist", "name:x", "X", text, None).unwrap();
                s.update_track_bookmark(&bm.id, "Intro", text).unwrap();
                s.sync_collect().unwrap();
            };
            let page = |s: &Store| s.sync_ops_for(&BTreeMap::new(), &all(), 100).unwrap().0;
            edit(&a, "base");
            let base = page(&a);
            b.sync_apply(&base, &all()).unwrap();
            edit(&a, "offline");
            let offline = page(&a);
            hub.sync_apply(&offline, &all()).unwrap();
            let delayed = page(&hub);
            if recreate {
                b.delete_note("artist", "name:x").unwrap();
                b.delete_track_bookmark(&bm.id).unwrap();
                b.sync_collect().unwrap();
                b.sync_restore(KIND_BOOKMARK, &bm.id).unwrap();
            }
            edit(&b, "intermediate");
            let intermediate = page(&b);
            for i in 0..35 {
                edit(&b, &format!("revision {i}"));
            }
            let latest = page(&b);
            // Freeze both pages before either endpoint has seen a merge.
            b.sync_apply(&delayed, &all()).unwrap();
            a.sync_apply(&latest, &all()).unwrap();
            hub.sync_apply(&latest, &all()).unwrap();
            for s in [&a, &b, &hub] {
                s.sync_apply(&base, &all()).unwrap();
                s.sync_apply(&intermediate, &all()).unwrap();
                s.sync_apply(&delayed, &all()).unwrap();
                for text in [
                    s.get_note("artist", "name:x").unwrap().unwrap().body,
                    s.get_track_bookmark(&bm.id).unwrap().unwrap().note,
                ] {
                    assert!(text.starts_with("revision 34"), "{text}");
                    assert_eq!(text.matches("offline").count(), 1, "{text}");
                    assert!(
                        !text.contains("base") && !text.contains("intermediate"),
                        "{text}"
                    );
                }
                assert_eq!(s.sync_conflict_log(10).unwrap().0, 2);
            }
            for op in latest
                .iter()
                .filter(|op| matches!(op.kind.as_str(), KIND_NOTE | KIND_BOOKMARK))
            {
                assert!(op.ancestors.len() <= 1);
            }
        }
    }

    #[test]
    fn rr4_window_delayed_ancestors_in_both_directions() {
        check_delayed_ancestors(34);
    }

    #[test]
    fn rr3_delayed_ancestors_in_both_directions() {
        check_delayed_ancestors(1);
    }

    fn check_delayed_ancestors(edits: usize) {
        let (_da, a) = open();
        let (_db, b) = open();
        a.save_track(&track("1")).unwrap();
        let bm = a
            .create_track_bookmark("src:1", None, &track("1"), 12.0, Some("Intro"))
            .unwrap();
        let edit = |s: &Store, text: &str| {
            s.set_note("artist", "name:x", "X", text, None).unwrap();
            s.update_track_bookmark(&bm.id, "Intro", text).unwrap();
            s.sync_collect().unwrap();
        };
        edit(&a, "old");
        let (old, _) = a.sync_ops_for(&BTreeMap::new(), &all(), 100).unwrap();
        b.sync_apply(&old, &all()).unwrap();
        for i in 0..edits {
            edit(&b, &i.to_string());
        }
        edit(&b, "latest");
        b.sync_apply(&old, &all()).unwrap();
        push(&b, &a);
        for s in [&a, &b] {
            assert_eq!(
                s.get_note("artist", "name:x").unwrap().unwrap().body,
                "latest"
            );
            assert_eq!(
                s.get_track_bookmark(&bm.id).unwrap().unwrap().note,
                "latest"
            );
            assert_eq!(s.sync_conflict_log(10).unwrap().0, 0);
        }
    }

    #[test]
    fn rr3_rejected_stream_cannot_monopolize_single_op_pages() {
        let (_da, a) = open();
        let (_db, b) = open();
        let h = history(&a);
        history(&b);
        for i in 0..10 {
            h.0.lock().unwrap().insert(i.to_string(), json!({}));
        }
        a.sync_collect().unwrap();
        let id = a.sync_device_id().unwrap();
        a.sync_peer_activate("b", "B", &all(), "initiator").unwrap();
        let mut first = a
            .sync_ops_for_peer("b", &b.sync_vv().unwrap(), &all(), 1)
            .unwrap()
            .0;
        first[0].hlc = "invalid".into();
        assert_eq!(b.sync_apply(&first, &all()).unwrap().rejected, 1);
        a.sync_peer_progress("b", Some(&b.sync_vv().unwrap()), 0, None)
            .unwrap();
        assert!(a.sync_delivery_warning("b").unwrap().is_some());
        a.set_note("artist", "name:x", "X", "later", None).unwrap();
        a.sync_collect().unwrap();
        for _ in 0..6 {
            let (mut page, _) = a
                .sync_ops_for_peer("b", &b.sync_vv().unwrap(), &all(), 1)
                .unwrap();
            if page[0].kind == KIND_HISTORY {
                assert_eq!(page[0].key, "0");
                page[0].hlc = "invalid".into();
            }
            b.sync_apply(&page, &all()).unwrap();
        }
        assert!(b.sync_delivery_warning(&id).unwrap().is_some());
        let (retry, _) = a
            .sync_ops_for_peer("b", &b.sync_vv().unwrap(), &all(), 100)
            .unwrap();
        assert_eq!(retry.len(), 10);
        assert!(retry.windows(2).all(|p| p[0].delivery < p[1].delivery));
        b.sync_apply(&retry, &all()).unwrap();
        a.sync_peer_progress("b", Some(&b.sync_vv().unwrap()), 0, None)
            .unwrap();
        assert!(a.sync_delivery_warning("b").unwrap().is_none());
        assert!(b.sync_delivery_warning(&id).unwrap().is_none());
        assert!(b.get_note("artist", "name:x").unwrap().is_some());
    }

    #[test]
    fn rr3_oversize_local_payload_never_published() {
        let (_d, a) = open();
        history(&a)
            .0
            .lock()
            .unwrap()
            .insert("huge".into(), json!("x".repeat(MAX_PAYLOAD_BYTES)));
        a.set_note("artist", "name:x", "X", "still delivered", None)
            .unwrap();
        assert!(a.sync_collect().is_err());
        assert!(a
            .sync_delivery_warning("b")
            .unwrap()
            .unwrap()
            .contains("256 KiB"));
        assert!(a
            .sync_ops_for(&BTreeMap::new(), &all(), 10)
            .unwrap()
            .0
            .iter()
            .any(|o| o.kind == KIND_NOTE));
        assert!(!a
            .sync_ops_for(&BTreeMap::new(), &all(), 10)
            .unwrap()
            .0
            .iter()
            .any(|o| o.key == "huge"));
    }

    #[test]
    fn rr3_oversize_organization_stays_local_until_reduced() {
        use burrata_core::playlist_hierarchy::{PlaylistFolder, PlaylistHierarchy};
        let (_d, a) = open();
        let mut layout = PlaylistHierarchy {
            schema_version: 1,
            folders: (0..500)
                .map(|position| PlaylistFolder {
                    id: uuid::Uuid::new_v4().to_string(),
                    name: "x".repeat(500),
                    position,
                    parent_id: None,
                })
                .collect(),
            playlists: vec![],
        };
        a.save_playlist_hierarchy(&layout).unwrap();
        assert!(a
            .sync_collect()
            .unwrap_err()
            .contains(KIND_PLAYLIST_ORGANIZATION));
        assert!(a
            .sync_record(KIND_PLAYLIST_ORGANIZATION, SIDEBAR_KEY)
            .unwrap()
            .is_none());
        layout.folders.truncate(1);
        a.save_playlist_hierarchy(&layout).unwrap();
        a.sync_collect().unwrap();
        assert!(a.sync_delivery_warning("peer").unwrap().is_none());
        assert!(a
            .sync_record(KIND_PLAYLIST_ORGANIZATION, SIDEBAR_KEY)
            .unwrap()
            .is_some());
    }
}
