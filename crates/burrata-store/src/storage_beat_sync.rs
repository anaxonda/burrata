//! Whole-song measurements and tap corrections shared between the owner's devices.
//!
//! They travel inside the device-sync exchange but not as sync records: older
//! versions ignore the extra field, and tens of thousands of results never enter
//! the record log, its fingerprints or its snapshots. Both sides name a song by
//! `AnalysisResource::shared_beat_key`, a correction by its audio key.
//!
//! * A reset starts a new generation (millisecond clock in origin) with an empty grid.
//!   New measurements inherit it. Older readers skip clocked rows, so read them
//!   again on upgrade.
//!   For ordinary beat grids, the greater of (method, model context, bytes) wins,
//!   whatever the order of arrival. A lost result is computed again, so removing
//!   one is not an event.
//! * A correction is the owner's edit: the later one wins, a removal leaves a
//!   dated marker. It lives in its own table and always applies over an analysis.
//!
//! Triggers note what changed locally (delete and insert: the conflict rule of the
//! writing statement would replace an `OR REPLACE` in them); [`Store::beat_sync_page`] turns notes into
//! rows a bounded number at a time. Each row has a local sequence number and a
//! peer keeps one position per device. All tables are additive.
use super::device_sync::{meta_get, meta_set, sync_device_id_in};
use super::*;
use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine};
use beat_corrections::BeatCorrection;
use burrata_core::analysis_model::{
    file_beat_key, AnalysisResource, BeatGridMeasurement, WholeTrackAnalysis,
    ASSET_ANALYSIS_VERSION, BEAT_METHOD, MAX_TRACK_SECONDS,
};
use serde_json::{json, Value};
use std::io::{Read, Write};

#[path = "storage_shared_measurements.rs"]
mod measurements;
pub(super) use measurements::{fill, index_file, stream_key};
use measurements::{BPM, KEY, LOUDNESS};

const ANALYSIS: i64 = 0;
const TAP: i64 = 1;
/// Where a pending note points: a stream analysis, a correction, a file's analysis.
const STREAM_NOTE: i64 = 0;
const TAP_NOTE: i64 = 1;
const ASSET_NOTE: i64 = 2;
const STREAMS: &str = "stream-analysis-v2";

/// Analyses kept for other devices (about 10 MB per 20,000).
const MAX_RESULTS: i64 = 50_000;
/// One page. A page of analyses is about 40 KB on the wire per 100 songs.
const PAGE_ITEMS: usize = 400;
const PAGE_BYTES: usize = 128 * 1024;
/// Notes worked off for one page, and in one go: an analysis can hold a 30 KB
/// waveform, and the writer is not kept from others for long.
const PAGE_NOTES: usize = 200;
const NOTES_AT_ONCE: usize = 40;
const MAX_ITEM_BYTES: usize = 32 * 1024;
const MAX_UNPACKED_BYTES: u64 = 128 * 1024;
const MAX_CLOCK_MS: i64 = 9_999_999_999_999;
const LEVELS: i64 = 10_000;

pub(super) fn initialize(conn: &Connection) -> Result<()> {
    let first: bool = conn
        .query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM sqlite_master WHERE name='beat_sync')",
            [],
            |row| row.get(0),
        )
        .map_err(err)?;
    let tx = conn.unchecked_transaction().map_err(err)?;
    // Replace the old grid-only filters once on upgrade.
    if first || meta_get(&tx, "beat-fields-v1")?.is_none() {
        tx.execute_batch(
            "DROP TRIGGER IF EXISTS beat_note_stream_new;
            DROP TRIGGER IF EXISTS beat_note_stream;
            DROP TRIGGER IF EXISTS beat_note_asset_new;
            DROP TRIGGER IF EXISTS beat_note_asset;",
        )
        .map_err(err)?;
        meta_set(&tx, "beat-fields-v1", "1")?;
        meta_set(&tx, "beat-backfill", "0:0")?;
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS beat_sync(
            kind INTEGER NOT NULL,key TEXT NOT NULL,seq INTEGER NOT NULL,
            rank INTEGER NOT NULL,origin TEXT NOT NULL DEFAULT '',payload BLOB NOT NULL,
            via INTEGER NOT NULL DEFAULT 0,PRIMARY KEY(kind,key)) WITHOUT ROWID;
         CREATE UNIQUE INDEX IF NOT EXISTS beat_sync_seq ON beat_sync(seq);
         CREATE TABLE IF NOT EXISTS beat_stream_audio(id TEXT PRIMARY KEY,key TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS beat_stream_key ON beat_stream_audio(key);
         CREATE TABLE IF NOT EXISTS beat_sort_file(id TEXT PRIMARY KEY,key TEXT NOT NULL) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS beat_sort_key ON beat_sort_file(key);
         CREATE TRIGGER IF NOT EXISTS beat_sort_gone AFTER DELETE ON local_assets BEGIN
            DELETE FROM beat_sort_file WHERE id=OLD.id;
         END;
         CREATE TRIGGER IF NOT EXISTS beat_stream_gone AFTER DELETE ON beat_stream_audio BEGIN
            UPDATE catalog_listings SET sort_metadata_projection=NULL,sort_projection_revision=NULL,
                sort_availability_revision=NULL,sort_availability_mask=NULL WHERE id=OLD.id;
         END;
         CREATE TABLE IF NOT EXISTS beat_sync_notes(
            kind INTEGER NOT NULL,key TEXT NOT NULL,at INTEGER NOT NULL,
            PRIMARY KEY(kind,key)) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS beat_tap_shared(source_key TEXT PRIMARY KEY) WITHOUT ROWID;
         CREATE TRIGGER IF NOT EXISTS beat_note_stream_new AFTER INSERT ON analysis_cache_records
         WHEN NEW.namespace IN ('stream-analysis-v2','stream-loudness-v1') BEGIN
            DELETE FROM beat_sync_notes WHERE kind=0 AND key=NEW.cache_key;
            INSERT INTO beat_sync_notes VALUES(0,NEW.cache_key,0);
         END;
         CREATE TRIGGER IF NOT EXISTS beat_note_stream AFTER UPDATE OF payload ON analysis_cache_records
         WHEN NEW.namespace IN ('stream-analysis-v2','stream-loudness-v1') BEGIN
            DELETE FROM beat_sync_notes WHERE kind=0 AND key=NEW.cache_key;
            INSERT INTO beat_sync_notes VALUES(0,NEW.cache_key,0);
         END;
         CREATE TRIGGER IF NOT EXISTS beat_note_asset_new AFTER INSERT ON asset_analyses
         WHEN NEW.status='completed' BEGIN
            DELETE FROM beat_sync_notes WHERE kind=2 AND key=NEW.asset_id;
            INSERT INTO beat_sync_notes VALUES(2,NEW.asset_id,0);
         END;
         CREATE TRIGGER IF NOT EXISTS beat_note_asset AFTER UPDATE OF payload ON asset_analyses
         WHEN NEW.status='completed' BEGIN
            DELETE FROM beat_sync_notes WHERE kind=2 AND key=NEW.asset_id;
            INSERT INTO beat_sync_notes VALUES(2,NEW.asset_id,0);
         END;
         CREATE TRIGGER IF NOT EXISTS beat_note_tap_new AFTER INSERT ON beat_corrections BEGIN
            DELETE FROM beat_sync_notes WHERE kind=1 AND key=NEW.source_key;
            INSERT INTO beat_sync_notes VALUES(1,NEW.source_key,0);
         END;
         CREATE TRIGGER IF NOT EXISTS beat_note_tap AFTER UPDATE ON beat_corrections BEGIN
            DELETE FROM beat_sync_notes WHERE kind=1 AND key=NEW.source_key;
            INSERT INTO beat_sync_notes VALUES(1,NEW.source_key,0);
         END;
         CREATE TRIGGER IF NOT EXISTS beat_note_tap_gone AFTER DELETE ON beat_corrections BEGIN
            DELETE FROM beat_sync_notes WHERE kind=1 AND key=OLD.source_key;
            INSERT INTO beat_sync_notes VALUES(1,OLD.source_key,
                CAST((julianday('now')-2440587.5)*86400000 AS INTEGER));
         END;",
    )
    .map_err(err)?;
    for (name, event, side) in [("change", "INSERT", "NEW"), ("evict", "DELETE", "OLD")] {
        tx.execute_batch(&format!(
            "CREATE TRIGGER IF NOT EXISTS beat_sort_{name} AFTER {event} ON beat_sync WHEN {side}.kind IN (2,3) BEGIN
            UPDATE catalog_listings SET sort_metadata_projection=NULL,sort_projection_revision=NULL,
                sort_availability_revision=NULL,sort_availability_mask=NULL
            WHERE recording_id IN (SELECT a.recording_id FROM beat_sort_file b JOIN local_assets a ON a.id=b.id WHERE b.key={side}.key)
                OR id IN (SELECT id FROM beat_stream_audio WHERE key={side}.key);
         END;"
        )).map_err(err)?;
    }
    if first {
        // Keys only: the payloads are read page by page during a sync.
        tx.execute_batch(
            "INSERT OR IGNORE INTO beat_sync_notes SELECT 1,source_key,0 FROM beat_corrections;",
        )
        .map_err(err)?;
    }
    tx.commit().map_err(err)
}

// --------------------------------------------------------------- one result

/// The grid as deflated JSON, its beat gaps as variable-length second
/// differences: about 330 bytes for a song of four minutes.
pub(super) fn pack(duration: f64, grid: &BeatGridMeasurement) -> Result<Vec<u8>> {
    let mut head = BeatGridMeasurement {
        levels: None, // Thirty times the rest; the other device draws its own.
        ..grid.clone()
    };
    let gaps = std::mem::take(&mut head.beat_deltas_ms);
    let mut plain = serde_json::to_vec(&(duration, head)).map_err(err)?;
    plain.push(0);
    let mut last = 0i64;
    for gap in gaps {
        let step = i64::from(gap) - last;
        last = i64::from(gap);
        let mut left = ((step << 1) ^ (step >> 63)) as u64;
        while left > 127 {
            plain.push(left as u8 | 128);
            left >>= 7;
        }
        plain.push(left as u8);
    }
    let mut out = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
    out.write_all(&plain).map_err(err)?;
    out.finish().map_err(err)
}

pub(super) fn unpack(payload: &[u8]) -> Option<(f64, BeatGridMeasurement)> {
    let mut plain = Vec::new();
    flate2::read::DeflateDecoder::new(payload)
        .take(MAX_UNPACKED_BYTES + 1)
        .read_to_end(&mut plain)
        .ok()?;
    if plain.len() as u64 > MAX_UNPACKED_BYTES {
        return None;
    }
    let end = plain.iter().position(|byte| *byte == 0)?;
    let (duration, mut grid): (f64, BeatGridMeasurement) =
        serde_json::from_slice(&plain[..end]).ok()?;
    let (mut last, mut value, mut shift) = (0i64, 0u64, 0);
    for byte in &plain[end + 1..] {
        if shift > 35 {
            return None;
        }
        value |= u64::from(byte & 127) << shift;
        shift += 7;
        if byte & 128 == 0 {
            last += (value >> 1) as i64 ^ -((value & 1) as i64);
            grid.beat_deltas_ms.push(u32::try_from(last).ok()?);
            (value, shift) = (0, 0);
        }
    }
    let sane = shift == 0 && (8.0..=MAX_TRACK_SECONDS + 1.).contains(&duration);
    (sane && grid.validate(duration).is_ok()).then_some((duration, grid))
}

fn level(grid: &BeatGridMeasurement) -> i64 {
    i64::from(BEAT_METHOD) * LEVELS + grid.model_frames().unwrap_or(0) as i64
}

type Row = (i64, String, Vec<u8>);

fn row(conn: &Connection, kind: i64, key: &str) -> Result<Option<Row>> {
    conn.prepare_cached("SELECT rank,origin,payload FROM beat_sync WHERE kind=?1 AND key=?2")
        .map_err(err)?
        .query_row(params![kind, key], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()
        .map_err(err)
}

fn put(conn: &Connection, kind: i64, key: &str, new: &Row, via: i64) -> Result<()> {
    conn.prepare_cached(
        "INSERT OR REPLACE INTO beat_sync(kind,key,seq,rank,origin,payload,via)
         VALUES(?1,?2,(SELECT COALESCE(MAX(seq),0)+1 FROM beat_sync),?3,?4,?5,?6)",
    )
    .map_err(err)?
    .execute(params![kind, key, new.0, new.1, new.2, via])
    .map(drop)
    .map_err(err)
}

/// A result of this device. One of the same level that is already here stays,
/// so a second analysis of the same song is not news.
fn put_own(
    conn: &Connection,
    key: &str,
    duration: f64,
    grid: &BeatGridMeasurement,
    measured_at: Option<&str>,
) -> Result<()> {
    let rank = level(grid);
    let (old, origin, _) = row(conn, ANALYSIS, key)?.unwrap_or_default();
    // A late cache note (including upgrade backfill) may describe the old
    // analysis. It cannot acquire the reset clock just by being read later.
    if measured_at.is_some_and(|at| {
        origin
            .parse::<i64>()
            .is_ok_and(|clock| timestamp_ms(at) < clock)
    }) || grid.validate(duration).is_err()
        || old >= rank
    {
        return Ok(());
    }
    let payload = pack(duration, grid)?;
    if payload.len() > MAX_ITEM_BYTES {
        return Ok(());
    }
    put(conn, ANALYSIS, key, &(rank, origin, payload), 0)
}

// -------------------------------------------------------------- local notes

fn timestamp_ms(text: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(text)
        .map_or(0, |at| at.timestamp_millis())
        .clamp(0, MAX_CLOCK_MS - 1)
}

fn read_tap(payload: &[u8]) -> Option<BeatCorrection> {
    let (reference_ms, period_ms) = serde_json::from_slice(payload).ok()?;
    Some(BeatCorrection {
        reference_ms,
        period_ms,
    })
}

fn tap_note(conn: &Connection, me: &str, key: &str, noted: i64) -> Result<()> {
    let local: Option<(f64, f64, String)> = conn
        .query_row(
            "SELECT reference_ms,period_ms,updated_at FROM beat_corrections WHERE source_key=?1",
            [key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(err)?;
    let known = row(conn, TAP, key)?;
    if known.is_none() && !is_shared_tap(conn, key)? {
        return Ok(()); // Other devices could play other audio under this key.
    }
    let (payload, at) = match &local {
        Some((reference, period, at)) => (
            serde_json::to_vec(&(reference, period)).map_err(err)?,
            timestamp_ms(at),
        ),
        // Nothing was ever here. A removal is kept even when no device heard of the
        // correction: a backup can hold it.
        None if known.is_none() && noted == 0 => return Ok(()),
        None => (Vec::new(), noted),
    };
    let at = match &known {
        Some((_, _, old)) if *old == payload => return Ok(()),
        // Made with the known one in view, whatever the clocks say.
        Some((clock, _, _)) => at.max(clock + 1),
        None => at,
    };
    put(conn, TAP, key, &(at, me.to_owned(), payload), 0)
}

fn is_shared_tap(conn: &Connection, key: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM beat_tap_shared WHERE source_key=?1)",
        [key],
        |r| r.get(0),
    )
    .map_err(err)
}

/// A correction from a backup made at `updated_at` was removed after that, here or
/// on another device. Restoring it would bring it back everywhere.
pub fn correction_removed_since(conn: &Connection, key: &str, updated_at: &str) -> Result<bool> {
    let made = timestamp_ms(updated_at);
    let removed =
        row(conn, TAP, key)?.is_some_and(|(clock, _, payload)| payload.is_empty() && clock >= made);
    Ok(removed
        || conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM beat_sync_notes WHERE kind=?1 AND key=?2 AND at>=?3 AND at>0)
                 AND EXISTS(SELECT 1 FROM beat_tap_shared WHERE source_key=?2)",
                params![TAP_NOTE, key, made],
                |r| r.get(0),
            )
            .map_err(err)?)
}

fn stream_note(conn: &Connection, cache_key: &str) -> Result<()> {
    let payload: Option<String> = conn
        .query_row(
            "SELECT payload FROM analysis_cache_records WHERE namespace=?1 AND cache_key=?2",
            [STREAMS, cache_key],
            |r| r.get(0),
        )
        .optional()
        .map_err(err)?;
    let Some(record) = payload
        .and_then(|text| serde_json::from_str::<WholeTrackAnalysis>(&text).ok())
        .filter(|record| record.validate().is_ok())
    else {
        return Ok(());
    };
    match record.resource.shared_beat_key() {
        Some(key) => measurements::offer_track(conn, &key, &record),
        _ => Ok(()),
    }
}

fn asset_note(conn: &Connection, asset_id: &str) -> Result<()> {
    let found: Option<(String, String)> = conn
        .query_row(
            "SELECT file_hash,payload FROM asset_analyses a
             WHERE asset_id=?1 AND version=?2 AND status='completed'
             AND file_hash=(SELECT hash FROM local_assets WHERE id=a.asset_id)",
            [asset_id, ASSET_ANALYSIS_VERSION],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(err)?;
    let Some((hash, payload)) = found else {
        return Ok(());
    };
    let Some(record) = serde_json::from_str::<Value>(&payload)
        .ok()
        .and_then(|mut v| serde_json::from_value::<WholeTrackAnalysis>(v["analysis"].take()).ok())
        .filter(|record| {
            record.validate().is_ok()
                && matches!(&record.resource, AnalysisResource::RegisteredAsset { file_hash, .. } if *file_hash == hash)
        })
    else {
        return Ok(());
    };
    match file_beat_key(&hash) {
        Some(key) => measurements::offer_track(conn, &key, &record),
        _ => Ok(()),
    }
}

/// Walk the two cache tables once, only during exchange. A full batch may
/// yield no shareable records, so carry the cursor independently of seq.
fn backfill(conn: &mut Connection, limit: usize) -> Result<bool> {
    let Some(cursor) = meta_get(conn, "beat-backfill")? else {
        return Ok(false);
    };
    if cursor == "done" {
        return Ok(false);
    }
    let (phase, after) = cursor.split_once(':').unwrap_or(("0", "0"));
    let (sql, next) = match phase {
        "0" => (
            "SELECT rowid,cache_key FROM analysis_cache_records
             WHERE rowid>?1 ORDER BY rowid LIMIT ?2",
            "1:0",
        ),
        "1" => (
            "SELECT rowid,asset_id FROM asset_analyses
             WHERE rowid>?1 ORDER BY rowid LIMIT ?2",
            "2:0",
        ),
        _ => (
            "SELECT rowid,id,hash FROM local_assets
             WHERE rowid>?1 ORDER BY rowid LIMIT ?2",
            "done",
        ),
    };
    let tx = conn.transaction().map_err(err)?;
    let mut last = 0;
    let mut count = 0;
    let kind = if phase == "0" {
        STREAM_NOTE
    } else {
        ASSET_NOTE
    };
    {
        let mut stmt = tx.prepare_cached(sql).map_err(err)?;
        let mut rows = stmt
            .query(params![
                after.parse::<i64>().unwrap_or_default(),
                limit as i64
            ])
            .map_err(err)?;
        while let Some(r) = rows.next().map_err(err)? {
            last = r.get::<_, i64>(0).map_err(err)?;
            count += 1;
            let id = r.get::<_, String>(1).map_err(err)?;
            if phase == "2" {
                let hash = r.get::<_, String>(2).map_err(err)?;
                index_file(&tx, &id, &hash)?;
                tx.execute("UPDATE catalog_listings SET sort_metadata_projection=NULL,sort_projection_revision=NULL,
                    sort_availability_revision=NULL,sort_availability_mask=NULL WHERE recording_id=(SELECT recording_id FROM local_assets WHERE id=?1)
                    AND EXISTS(SELECT 1 FROM beat_sync b JOIN beat_sort_file f ON b.key=f.key WHERE f.id=?1 AND b.kind IN (2,3))",[id]).map_err(err)?;
            } else {
                tx.execute(
                    "INSERT OR IGNORE INTO beat_sync_notes VALUES(?1,?2,0)",
                    params![kind, id],
                )
                .map_err(err)?;
            }
        }
    }
    let cursor = if count == limit {
        format!("{phase}:{last}")
    } else {
        next.into()
    };
    meta_set(&tx, "beat-backfill", &cursor)?;
    tx.commit().map_err(err)?;
    Ok(cursor != "done")
}

/// Turn up to `limit` notes into rows, corrections first. Returns whether notes are left.
fn collect(conn: &mut Connection, limit: usize) -> Result<bool> {
    let filling = backfill(conn, limit)?;
    let mut notes: Vec<(i64, String, i64)> = Vec::new();
    for sql in [
        "SELECT kind,key,at FROM beat_sync_notes WHERE kind=1 LIMIT ?1",
        "SELECT kind,key,at FROM beat_sync_notes WHERE kind<>1 LIMIT ?1",
    ] {
        let mut stmt = conn.prepare_cached(sql).map_err(err)?;
        let rows = stmt
            .query_map([(limit - notes.len()) as i64], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(err)?;
        for note in rows {
            notes.push(note.map_err(err)?);
        }
    }
    if notes.is_empty() {
        return Ok(filling);
    }
    let me = sync_device_id_in(conn)?;
    let tx = conn.transaction().map_err(err)?;
    for (kind, key, at) in &notes {
        match *kind {
            TAP_NOTE => tap_note(&tx, &me, key, *at)?,
            STREAM_NOTE => {
                stream_note(&tx, key)?;
                measurements::stream_level(&tx, key)?;
            }
            ASSET_NOTE => {
                asset_note(&tx, key)?;
                measurements::file_level(&tx, key)?;
            }
            _ => {}
        }
        tx.prepare_cached("DELETE FROM beat_sync_notes WHERE kind=?1 AND key=?2")
            .map_err(err)?
            .execute(params![kind, key])
            .map_err(err)?;
    }
    trim(&tx, MAX_RESULTS)?;
    tx.commit().map_err(err)?;
    if filling {
        return Ok(true);
    }
    conn.query_row("SELECT EXISTS(SELECT 1 FROM beat_sync_notes)", [], |r| {
        r.get(0)
    })
    .map_err(err)
}

/// Drop the analyses that changed longest ago. Corrections always stay.
fn trim(conn: &Connection, keep: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM beat_sync WHERE kind<>1 AND NOT(kind=0 AND origin<>'') AND seq<=
            (SELECT seq FROM beat_sync ORDER BY seq DESC LIMIT 1 OFFSET ?1)",
        [keep],
    )
    .map(drop)
    .map_err(err)
}

// ----------------------------------------------------------------- exchange

/// This database's own numbering. A restored or new profile gets a new one.
fn epoch(conn: &Connection) -> Result<String> {
    if let Some(epoch) = meta_get(conn, "beats-epoch")? {
        return Ok(epoch);
    }
    let epoch = uuid::Uuid::new_v4().simple().to_string()[..12].to_owned();
    meta_set(conn, "beats-epoch", &epoch)?;
    Ok(epoch)
}

fn peer_mark(peer: &str) -> i64 {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(peer.as_bytes());
    i64::from_le_bytes(digest[..8].try_into().expect("eight bytes")) | 1
}

/// With the method: a version that knows a newer one reads everything again,
/// including what the one before it could not check.
fn position_key(peer: &str) -> String {
    format!("beats-have:fields2:{BEAT_METHOD}:{peer}")
}

fn valid_key(kind: i64, key: &str) -> bool {
    match kind {
        ANALYSIS | BPM | KEY | LOUDNESS => {
            key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit())
        }
        TAP => !key.is_empty() && key.len() <= 256,
        _ => false,
    }
}

impl Store {
    /// The beats kept for the owner's devices of the audio `resource` names,
    /// whichever device found them. `matches` checks the length they were found on.
    pub fn synced_beats(
        &self,
        resource: &AnalysisResource,
        matches: impl Fn(f64) -> bool,
    ) -> Option<BeatGridMeasurement> {
        let key = resource.shared_beat_key()?;
        let found = row(&*self.lock_read_connection().ok()?, ANALYSIS, &key).ok()??;
        if found.0 / LEVELS < i64::from(BEAT_METHOD) {
            return None;
        }
        unpack(&found.2)
            .filter(|(duration, _)| matches(*duration))
            .map(|(_, grid)| grid)
    }

    /// The correction's key names the same audio on every device: sync it.
    pub fn share_beat_correction(&self, source_key: &str) -> Result<()> {
        let conn = self.lock_connection()?;
        let new = conn
            .execute(
                "INSERT OR IGNORE INTO beat_tap_shared VALUES(?1)",
                [source_key],
            )
            .map_err(err)?;
        if new > 0 {
            conn.execute(
                "INSERT OR IGNORE INTO beat_sync_notes VALUES(?1,?2,0)",
                params![TAP_NOTE, source_key],
            )
            .map_err(err)?;
        }
        Ok(())
    }

    /// Offer beats that are stored in no analysis record to the other devices.
    pub fn offer_beats(
        &self,
        resource: &AnalysisResource,
        duration: f64,
        grid: &BeatGridMeasurement,
    ) -> Result<()> {
        match resource.shared_beat_key() {
            Some(key) => {
                let conn = self.lock_connection()?;
                put_own(&conn, &key, duration, grid, None)?;
                trim(&conn, MAX_RESULTS)
            }
            None => Ok(()),
        }
    }

    /// How far this device has read `peer`'s beats, for the next message to it.
    pub fn beat_sync_position(&self, peer: &str) -> Result<String> {
        Ok(self.sync_meta(&position_key(peer))?.unwrap_or_default())
    }

    /// The next beats for `peer`, which has read up to `have`.
    pub fn beat_sync_page(&self, peer: &str, have: &str) -> Result<Value> {
        let mut more = true;
        for _ in 0..PAGE_NOTES / NOTES_AT_ONCE {
            more = collect(&mut *self.lock_connection()?, NOTES_AT_ONCE)?;
            if !more {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let conn = self.lock_connection()?;
        let epoch = epoch(&conn)?;
        let latest: i64 = conn
            .query_row("SELECT COALESCE(MAX(seq),0) FROM beat_sync", [], |r| {
                r.get(0)
            })
            .map_err(err)?;
        let after = have
            .split_once(':')
            .filter(|(of, _)| *of == epoch)
            .and_then(|(_, seq)| seq.parse::<i64>().ok())
            .filter(|seq| (0..=latest).contains(seq))
            .unwrap_or(0);
        let (mut upto, mut bytes, mut items) = (after, 0, Vec::new());
        let mut stmt = conn
            .prepare_cached(
                "SELECT seq,kind,key,rank,origin,payload FROM beat_sync
                 WHERE seq>?1 AND via<>?2 AND (kind<>0 OR length(key)=32) ORDER BY seq",
            )
            .map_err(err)?;
        let mut rows = stmt.query(params![after, peer_mark(peer)]).map_err(err)?;
        let mut full = false;
        while let Some(r) = rows.next().map_err(err)? {
            let payload: Vec<u8> = r.get(5).map_err(err)?;
            if items.len() >= PAGE_ITEMS
                || (!items.is_empty() && bytes + payload.len() > PAGE_BYTES)
            {
                full = true;
                break;
            }
            bytes += payload.len();
            upto = r.get(0).map_err(err)?;
            items.push(json!([
                r.get::<_, i64>(1).map_err(err)?,
                r.get::<_, String>(2).map_err(err)?,
                r.get::<_, i64>(3).map_err(err)?,
                r.get::<_, String>(4).map_err(err)?,
                STANDARD_NO_PAD.encode(payload),
            ]));
        }
        if !full {
            upto = latest;
        }
        more |= full;
        Ok(json!({"epoch": epoch, "upto": upto, "items": items, "more": more}))
    }

    /// Merge a page from `peer`. An item that does not check out is skipped.
    /// Returns how many changed something here.
    pub fn beat_sync_apply(&self, peer: &str, page: &Value) -> Result<usize> {
        self.beat_sync_apply_checked(peer, page, &|| Ok(()))
    }

    pub fn beat_sync_apply_checked(
        &self,
        peer: &str,
        page: &Value,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<usize> {
        let (Some(epoch), Some(upto), Some(items)) = (
            page["epoch"].as_str().filter(|e| {
                (1..=32).contains(&e.len()) && e.bytes().all(|b| b.is_ascii_alphanumeric())
            }),
            page["upto"].as_i64().filter(|n| *n >= 0),
            page["items"]
                .as_array()
                .filter(|items| items.len() <= PAGE_ITEMS),
        ) else {
            return Ok(0);
        };
        // As `beat_sync_page` counts; one item alone may be larger.
        let bytes: usize = items
            .iter()
            .filter_map(|item| item[4].as_str())
            .map(|packed| packed.len() * 3 / 4)
            .sum();
        if items.len() > 1 && bytes > PAGE_BYTES {
            return Err("The page of beats is too large.".into());
        }
        let have = format!("{epoch}:{upto}");
        if items.is_empty() && self.beat_sync_position(peer)? == have {
            return Ok(0);
        }
        let me = self.sync_device_id()?;
        let mut conn = self.lock_connection()?;
        check()?;
        let tx = conn.transaction().map_err(err)?;
        let mut changed = 0;
        for item in items {
            let Some((kind, key, new)) = checked(item) else {
                continue;
            };
            if kind == TAP {
                // A change made here that no sync has picked up yet takes part.
                let noted = tx
                    .query_row(
                        "DELETE FROM beat_sync_notes WHERE kind=?1 AND key=?2 RETURNING at",
                        params![TAP_NOTE, key],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(err)?;
                tx.execute("INSERT OR IGNORE INTO beat_tap_shared VALUES(?1)", [&key])
                    .map_err(err)?;
                if let Some(at) = noted {
                    tap_note(&tx, &me, &key, at)?;
                }
            }
            if row(&tx, kind, &key)?.is_some_and(|old| !measurements::wins(kind, &new, &old)) {
                continue;
            }
            if kind == ANALYSIS && !new.1.is_empty() {
                tx.execute("DELETE FROM beat_prints WHERE key=?1", [&key])
                    .map_err(err)?;
                // The sort index may predate a file replacement.
                let mut files = tx.prepare_cached("SELECT a.hash FROM beat_sort_file b JOIN local_assets a ON a.id=b.id WHERE b.key=?1").map_err(err)?;
                for hash in files
                    .query_map([&key], |r| r.get::<_, String>(0))
                    .map_err(err)?
                {
                    let hash = hash.map_err(err)?;
                    if file_beat_key(&hash).as_ref() == Some(&key) {
                        clear_file_beats(&tx, &hash)?;
                    }
                }
            }
            put(&tx, kind, &key, &new, peer_mark(peer))?;
            changed += 1;
            if kind == TAP {
                match read_tap(&new.2) {
                    Some(tap) => tx.execute(
                        "INSERT OR REPLACE INTO beat_corrections(source_key,reference_ms,period_ms,updated_at) VALUES(?1,?2,?3,?4)",
                        params![
                            key,
                            tap.reference_ms,
                            tap.period_ms,
                            chrono::DateTime::from_timestamp_millis(new.0)
                                .unwrap_or_default()
                                .to_rfc3339()
                        ],
                    ),
                    None => tx.execute("DELETE FROM beat_corrections WHERE source_key=?1", [&key]),
                }
                .map_err(err)?;
            }
        }
        trim(&tx, MAX_RESULTS)?;
        meta_set(&tx, &position_key(peer), &have)?;
        check()?;
        tx.commit().map_err(err)?;
        Ok(changed)
    }
}

fn clear_file_beats(conn: &Connection, hash: &str) -> Result<()> {
    conn.execute("DELETE FROM beat_levels WHERE file_hash=?1", [hash])
        .map_err(err)?;
    conn.execute(
        "DELETE FROM asset_analyses WHERE file_hash=?1 AND version=?2",
        params![hash, ASSET_ANALYSIS_VERSION],
    )
    .map(drop)
    .map_err(err)
}

// A source without a proven encoding only has a local cache identity. Never
// send these 64-character keys to another device.
fn beat_key(audio: &AnalysisResource) -> Result<String> {
    audio
        .shared_beat_key()
        .map(Ok)
        .unwrap_or_else(|| audio.cache_identity().map_err(err))
}

fn clock_in(conn: &Connection, key: &str) -> Result<Option<i64>> {
    conn.query_row(
        "SELECT origin FROM beat_sync WHERE kind=0 AND key=?1",
        [key],
        |r| Ok(r.get::<_, String>(0)?.parse().ok()),
    )
    .optional()
    .map(Option::flatten)
    .map_err(err)
}

impl Store {
    pub fn beat_clock(&self, audio: &AnalysisResource) -> Option<i64> {
        clock_in(&*self.lock_read_connection().ok()?, &beat_key(audio).ok()?).ok()?
    }

    pub fn file_beat_clock(&self, hash: &str) -> Result<Option<i64>> {
        let key = file_beat_key(hash).ok_or("Invalid file hash")?;
        clock_in(&*self.lock_read_connection()?, &key)
    }

    pub fn asset_beat_version(&self, asset: &str) -> Result<(String, Option<i64>)> {
        let conn = self.lock_read_connection()?;
        let hash: String = conn
            .query_row("SELECT hash FROM local_assets WHERE id=?1", [asset], |r| {
                r.get(0)
            })
            .map_err(err)?;
        let clock = clock_in(&conn, &file_beat_key(&hash).ok_or("Invalid file hash")?)?;
        Ok((hash, clock))
    }

    /// A reset can commit while the decoder holds the song slot. Check the
    /// generation read before opening the cache, under the same write lock
    /// as every derived copy, including the grid offered to other devices.
    pub fn publish_file_analysis(
        &self,
        record: &WholeTrackAnalysis,
        expected: Option<i64>,
        print: Option<&[u8]>,
    ) -> Result<()> {
        let AnalysisResource::RegisteredAsset {
            asset_id,
            file_hash,
            ..
        } = &record.resource
        else {
            return Err("Expected a registered file".into());
        };
        let key = beat_key(&record.resource)?;
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        if clock_in(&tx, &key)? != expected {
            return Err("Beat analysis superseded".into());
        }
        let mut stored = record.clone();
        if let Some(grid) = &mut stored.beat_grid {
            if let Some(levels) = grid.levels.take() {
                Self::put_levels(&tx, file_hash, &levels)?;
            }
            if let Some(bytes) = print {
                Self::put_print(&tx, &record.resource, record.duration_seconds, grid, bytes)?;
            }
            put_own(&tx, &key, record.duration_seconds, grid, None)?;
            trim(&tx, MAX_RESULTS)?;
        }
        Self::save_analysis_record_in(
            &tx,
            asset_id,
            file_hash,
            ASSET_ANALYSIS_VERSION,
            "completed",
            &json!({
                "bpm":stored.bpm.as_ref().map(|v|v.bpm), "key":stored.key.as_ref().map(|v|&v.key), "analysis":stored
            }),
        )?;
        tx.commit().map_err(err)
    }

    pub fn offer_current_beats(
        &self,
        audio: &AnalysisResource,
        expected: Option<i64>,
        duration: f64,
        grid: &BeatGridMeasurement,
    ) -> Result<()> {
        let Some(key) = audio.shared_beat_key() else {
            return Ok(());
        };
        let conn = self.lock_connection()?;
        if clock_in(&conn, &key)? != expected {
            return Err("Beat analysis superseded".into());
        }
        put_own(&conn, &key, duration, grid, None)?;
        trim(&conn, MAX_RESULTS)
    }

    pub fn reset_beats(&self, audio: &AnalysisResource, tap: &str, shared: bool) -> Result<()> {
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        let mut key = beat_key(audio)?;
        if matches!(audio, AnalysisResource::Stream { .. }) {
            // A stopped stream can still have a single saved rendition. Check
            // its source and, when specified, encoding before deleting it.
            let source = audio.cache_identity().map_err(err)?;
            let raw: Option<String> = tx.query_row(
                "SELECT payload FROM analysis_cache_records WHERE namespace=?1 AND cache_key=?2",
                params![STREAMS,source], |r| r.get(0)
            ).optional().map_err(err)?;
            if let Some(saved) = raw
                .and_then(|v| serde_json::from_str::<WholeTrackAnalysis>(&v).ok())
                .filter(|r| {
                    r.resource.cache_identity().ok().as_ref() == Some(&source)
                        && (!audio.names_exact_audio()
                            || r.resource.shared_beat_key().as_ref() == Some(&key))
                })
            {
                key = beat_key(&saved.resource)?;
                tx.execute(
                    "DELETE FROM analysis_cache_records WHERE namespace=?1 AND cache_key=?2",
                    params![STREAMS, source],
                )
                .map_err(err)?;
            }
        }
        let now = chrono::Utc::now();
        let old = row(&tx, ANALYSIS, &key)?
            .and_then(|r| r.1.parse::<i64>().ok())
            .unwrap_or(0);
        let clock = now.timestamp_millis().max(old + 1);
        put(&tx, ANALYSIS, &key, &(0, format!("{clock:013}"), vec![]), 0)?;
        tx.execute("DELETE FROM beat_prints WHERE key=?1", [&key])
            .map_err(err)?;
        if let AnalysisResource::RegisteredAsset {
            asset_id,
            file_hash,
            recording_id,
        } = audio
        {
            let valid: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM local_assets WHERE id=?1 AND hash=?2 AND recording_id=?3)",
                params![asset_id,file_hash,recording_id], |r| r.get(0)
            ).map_err(err)?;
            if !valid {
                return Err("Audio changed".into());
            }
            clear_file_beats(&tx, file_hash)?;
        }
        tx.execute("DELETE FROM beat_corrections WHERE source_key=?1", [tap])
            .map_err(err)?;
        if shared || is_shared_tap(&tx, tap)? {
            tx.execute("INSERT OR IGNORE INTO beat_tap_shared VALUES(?1)", [tap])
                .map_err(err)?;
            let old = row(&tx, TAP, tap)?.map_or(0, |r| r.0);
            put(
                &tx,
                TAP,
                tap,
                &(
                    now.timestamp_millis().max(old + 1),
                    sync_device_id_in(&tx)?,
                    vec![],
                ),
                0,
            )?;
            tx.execute("DELETE FROM beat_sync_notes WHERE kind=1 AND key=?1", [tap])
                .map_err(err)?;
        }
        tx.commit().map_err(err)
    }
}

fn checked(item: &Value) -> Option<(i64, String, Row)> {
    let (kind, key) = (item[0].as_i64()?, item[1].as_str()?);
    let (rank, origin, packed) = (item[2].as_i64()?, item[3].as_str()?, item[4].as_str()?);
    if !valid_key(kind, key) || origin.len() > 64 || packed.len() > MAX_ITEM_BYTES * 4 / 3 + 4 {
        return None;
    }
    let payload = STANDARD_NO_PAD.decode(packed).ok()?;
    if matches!(kind, BPM | KEY | LOUDNESS) {
        return Some((
            kind,
            key.to_owned(),
            measurements::incoming(kind, rank, origin, &payload)?,
        ));
    }
    let valid = match kind {
        ANALYSIS
            if !origin.is_empty()
                && (origin.len() != 13
                    || !origin.bytes().all(|b| b.is_ascii_digit())
                    || origin.parse::<i64>().ok()? >= MAX_CLOCK_MS) =>
        {
            false
        }
        ANALYSIS if payload.is_empty() => rank == 0 && !origin.is_empty(),
        ANALYSIS => {
            // A newer method may use a grid this version cannot check: it is not kept.
            let (_, grid) = unpack(&payload)?;
            rank % LEVELS == grid.model_frames().unwrap_or(0) as i64
                && (1..=1_000).contains(&(rank / LEVELS))
        }
        _ => {
            (0..MAX_CLOCK_MS).contains(&rank)
                && !origin.is_empty()
                && (payload.is_empty()
                    || read_tap(&payload).is_some_and(|tap| tap.is_valid_for(key)))
        }
    };
    valid.then(|| (kind, key.to_owned(), (rank, origin.to_owned(), payload)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use burrata_core::analysis_model::{ANALYZER_VERSION, SCHEMA_VERSION};

    fn open() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_for_test(&dir.path().join("beats.sqlite")).unwrap();
        (dir, store)
    }

    /// A grid of `n` beats with the small unevenness of a real one.
    fn grid(version: u32, n: u32) -> BeatGridMeasurement {
        BeatGridMeasurement {
            method: Some(BeatGridMeasurement::MODEL.into()),
            version,
            first_beat_ms: 140.,
            beats_per_bar: 4,
            downbeat_offset_ms: None,
            downbeat_confidence: 0.,
            beat_count: n as usize,
            sections: vec![],
            beat_deltas_ms: (1..n)
                .map(|i| 500 + [0, 0, 20, 0, 0, 0, 20][(i * i % 7) as usize])
                .collect(),
            levels: None,
        }
    }

    /// `track` is the local listing: it differs between devices.
    fn song(n: usize, track: &str, variant: Option<&str>) -> AnalysisResource {
        AnalysisResource::Stream {
            recording_id: track.into(),
            provider: "youtube".into(),
            source_identity_sha256: format!("{n:064x}"),
            audio_variant_sha256: variant.map(|v| v.repeat(64)),
            playback_only: false,
        }
    }

    fn save(store: &Store, resource: &AnalysisResource, duration: f64, grid: BeatGridMeasurement) {
        let record = WholeTrackAnalysis {
            schema_version: SCHEMA_VERSION,
            analyzer_version: ANALYZER_VERSION.into(),
            resource: resource.clone(),
            duration_seconds: duration,
            scope: "wholeTrack".into(),
            coverage: 1.,
            measured_at: "2026-01-01T00:00:00Z".into(),
            bpm: None,
            key: None,
            waveform: None,
            beat_grid: Some(grid),
        };
        let key = resource.cache_identity().unwrap();
        store
            .write_analysis_cache_record(STREAMS, &key, &json!(record), None)
            .unwrap();
    }

    /// One direction, page by page, as the exchange does. Returns (items, bytes).
    fn pull(from: &Store, to: &Store) -> (usize, usize) {
        let (sender, receiver) = (from.sync_device_id().unwrap(), to.sync_device_id().unwrap());
        let (mut items, mut bytes) = (0, 0);
        loop {
            let have = to.beat_sync_position(&sender).unwrap();
            let page = from.beat_sync_page(&receiver, &have).unwrap();
            items += page["items"].as_array().unwrap().len();
            bytes += page.to_string().len();
            assert!(page.to_string().len() < 256 * 1024);
            to.beat_sync_apply(&sender, &page).unwrap();
            if page["more"] != true {
                return (items, bytes);
            }
        }
    }

    fn settle(a: &Store, b: &Store) {
        for _ in 0..3 {
            pull(a, b);
            pull(b, a);
        }
        assert_eq!((pull(a, b).0, pull(b, a).0), (0, 0));
    }

    fn beats(store: &Store, resource: &AnalysisResource) -> Option<BeatGridMeasurement> {
        store.synced_beats(resource, |_| true)
    }

    fn tap(reference_ms: f64) -> BeatCorrection {
        BeatCorrection {
            reference_ms,
            period_ms: 468.75,
        }
    }

    /// As the tool does for a verified file.
    fn set(store: &Store, key: &str, tap: Option<BeatCorrection>) {
        store.set_beat_correction(key, tap).unwrap();
        if tap.is_some() {
            store.share_beat_correction(key).unwrap();
        }
    }

    fn results(resource: AnalysisResource, bpm: Option<f64>, key: bool) -> WholeTrackAnalysis {
        use burrata_core::analysis_model::{BpmMeasurement, KeyMeasurement};
        WholeTrackAnalysis {
            resource,
            schema_version: SCHEMA_VERSION,
            analyzer_version: ANALYZER_VERSION.into(),
            scope: "wholeTrack".into(),
            coverage: 1.,
            duration_seconds: 250.,
            measured_at: "fixture".into(),
            bpm: bpm.map(|bpm| BpmMeasurement {
                provenance: None,
                bpm,
                confidence: 0.8,
                related_tempo_alternative_bpm: None,
            }),
            key: key.then(|| KeyMeasurement {
                provenance: None,
                key: "Dm".into(),
                confidence: 1.,
                whole_track_key: "Dm".into(),
                window_keys: vec![Some("Dm".into()); 5],
                agreement_count: 5,
            }),
            waveform: None,
            beat_grid: None,
        }
    }

    #[test]
    fn partial_results_merge_in_both_orders_and_newer_methods_survive_replay() {
        let ((_a, a), (_b, b), (_c, c), (_d, d)) = (open(), open(), open(), open());
        let audio = song(5, "source", Some("a"));
        let other = song(5, "receiver", Some("a"));
        for (store, record) in [
            (&a, results(audio.clone(), Some(115.), false)),
            (&b, results(audio.clone(), None, true)),
        ] {
            store
                .write_analysis_cache_record(
                    STREAMS,
                    &audio.cache_identity().unwrap(),
                    &json!(record),
                    None,
                )
                .unwrap();
        }
        pull(&a, &c);
        pull(&b, &c);
        pull(&b, &d);
        pull(&a, &d);
        for store in [&c, &d] {
            let got = store.synced_measurements(&other, |d| d == 250.).unwrap();
            assert_eq!(got.bpm.unwrap().bpm, 115.);
            assert_eq!(got.key.unwrap().key, "Dm");
            assert!(got.waveform.is_none());
            assert!(store
                .synced_measurements(&song(5, "receiver", Some("b")), |_| true)
                .is_none());
            assert!(store.synced_measurements(&other, |d| d < 200.).is_none());
        }
        let mut page = a.beat_sync_page("peer", "").unwrap();
        let old = page.clone();
        let item = &mut page["items"][0];
        item[2] = json!(20800);
        item[4] = json!(STANDARD_NO_PAD.encode(
            serde_json::to_vec(&(250., results(audio, Some(130.), false).bpm.unwrap())).unwrap()
        ));
        assert_eq!(c.beat_sync_apply("future", &page).unwrap(), 1);
        assert_eq!(c.beat_sync_apply("past", &old).unwrap(), 0);
        let got = c.synced_measurements(&other, |_| true).unwrap();
        assert_eq!(got.bpm.unwrap().bpm, 130.);
        assert_eq!(got.key.unwrap().key, "Dm");
        for bad in [
            json!([250.,{"bpm":999,"confidence":0.8}]),
            json!([0.,{"bpm":110,"confidence":0.8}]),
            json!("x".repeat(1100)),
        ] {
            page["items"][0][2] = json!(30800);
            page["items"][0][4] = json!(STANDARD_NO_PAD.encode(bad.to_string()));
            assert_eq!(c.beat_sync_apply("bad", &page).unwrap(), 0);
        }
    }

    #[test]
    fn upgrade_pages_existing_key_only_records_once() {
        let (dir, a) = open();
        // Simulate a beat-aware installation that already drained its grid notes.
        for n in 0..=PAGE_NOTES {
            let audio = song(n, "listing", Some("a"));
            a.write_analysis_cache_record(
                STREAMS,
                &audio.cache_identity().unwrap(),
                &json!(results(audio, None, true)),
                None,
            )
            .unwrap();
        }
        a.lock_connection()
            .unwrap()
            .execute_batch(
                "DELETE FROM beat_sync_notes; DELETE FROM sync_meta WHERE key='beat-fields-v1';",
            )
            .unwrap();
        drop(a);
        let a = Store::open_for_test(&dir.path().join("beats.sqlite")).unwrap();
        assert!(!a
            .lock_connection()
            .unwrap()
            .query_row("SELECT EXISTS(SELECT 1 FROM beat_sync_notes)", [], |r| r
                .get::<_, bool>(
                0
            ))
            .unwrap());
        let (_b, b) = open();
        let first = a.beat_sync_page("other", "").unwrap();
        assert_eq!(first["more"], true);
        assert_eq!(first["items"].as_array().unwrap().len(), PAGE_NOTES);
        assert_eq!(b.beat_sync_apply("source", &first).unwrap(), PAGE_NOTES);
        let last = a
            .beat_sync_page("other", &b.beat_sync_position("source").unwrap())
            .unwrap();
        assert_eq!(b.beat_sync_apply("source", &last).unwrap(), 1);
        assert_eq!(last["more"], false);
        assert_eq!(
            a.sync_meta("beat-backfill").unwrap().as_deref(),
            Some("done")
        );
    }

    #[test]
    fn legacy_beats_reader_skips_fields_and_legacy_page_still_merges() {
        let ((_a, a), (_b, b)) = (open(), open());
        let audio = song(3, "source", Some("e"));
        let mut record = results(audio.clone(), Some(120.), true);
        record.beat_grid = Some(grid(3, 400));
        a.write_analysis_cache_record(
            STREAMS,
            &audio.cache_identity().unwrap(),
            &json!(record),
            None,
        )
        .unwrap();
        let mut page = a.beat_sync_page("legacy", "").unwrap();
        let items = page["items"].as_array_mut().unwrap();
        assert_eq!(items.len(), 3);
        // The previous valid_key only admitted 0 and 1. Its original grid
        // decoder and rank are unchanged.
        items.retain(|item| matches!(item[0].as_i64(), Some(0 | 1)));
        assert_eq!(items.len(), 1);
        assert_eq!(
            unpack(
                &STANDARD_NO_PAD
                    .decode(items[0][4].as_str().unwrap())
                    .unwrap()
            )
            .unwrap()
            .1,
            grid(3, 400)
        );
        assert_eq!(b.beat_sync_apply("legacy", &page).unwrap(), 1);
        assert_eq!(beats(&b, &audio), record.beat_grid);
        assert!(b.synced_measurements(&audio, |_| true).is_none());
        pull(&a, &b);
        assert!(b.synced_measurements(&audio, |_| true).is_some());
    }

    #[test]
    fn resolved_stream_fields_reach_warm_sorts_and_respect_explicit_clears() {
        let ((_a, a), (_b, b)) = (open(), open());
        for (id, bpm) in [("one", None), ("two", Some(110.))] {
            b.save_track(&Track {
                id: format!("youtube:{id}"),
                provider: "youtube".into(),
                provider_id: id.into(),
                title: id.into(),
                artist: "artist".into(),
                bpm,
                ..Default::default()
            })
            .unwrap();
        }
        let audio = song(3, "youtube:one", Some("e"));
        b.bind_stream_audio(&audio).unwrap();
        while b.backfill_sort_availability_batch(10).unwrap() != 0 {}
        a.offer_measurements(&audio, &results(audio.clone(), Some(90.), true))
            .unwrap();
        pull(&a, &b);
        let sorted = || {
            b.list_tracks_page_exact_cached(
                "library",
                None,
                10,
                0,
                None,
                Some("bpm"),
                Some("asc"),
                None,
                None,
                None,
                None,
            )
            .unwrap()
            .0
        };
        assert_eq!(sorted()[0].bpm, Some(90.));
        while b.backfill_sort_availability_batch(10).unwrap() != 0 {}
        let hydrated = sorted();
        assert_eq!(hydrated[0].key.as_deref(), Some("Dm"));
        b.save_track(&hydrated[0]).unwrap();
        b.lock_connection().unwrap().execute("UPDATE recordings SET manual_metadata=?1 WHERE id=(SELECT recording_id FROM catalog_listings WHERE id='youtube:one')",[json!({"bpm":null,"key":"G"}).to_string()]).unwrap();
        let track = b.get_track("youtube:one").unwrap().unwrap();
        assert_eq!(track.bpm, None);
        assert_eq!(track.key.as_deref(), Some("G"));
        b.bind_stream_audio(&song(3, "youtube:one", Some("a")))
            .unwrap();
        b.lock_connection()
            .unwrap()
            .execute("UPDATE recordings SET manual_metadata='{}'", [])
            .unwrap();
        assert!(b.get_track("youtube:one").unwrap().unwrap().key.is_none());
    }

    #[test]
    fn audio_that_is_not_certain_stays_on_the_device() {
        let ((_a, a), (_b, b)) = (open(), open());
        // Two encodes of one video, equally long, the second with 180 ms more padding.
        let mut late = grid(3, 480);
        late.first_beat_ms += 180.;
        save(&a, &song(1, "x", Some("c")), 250., grid(3, 480));
        save(&b, &song(1, "x", Some("d")), 250., late.clone());
        // Without the encoding nobody can tell which one it is.
        save(&a, &song(2, "x", None), 250., grid(3, 480));
        a.set_beat_correction("video", Some(tap(900.))).unwrap();
        settle(&a, &b);
        for store in [&a, &b] {
            assert_eq!(beats(store, &song(1, "x", Some("c"))), Some(grid(3, 480)));
            assert_eq!(beats(store, &song(1, "x", Some("d"))), Some(late.clone()));
            assert_eq!(beats(store, &song(1, "x", None)), None);
            assert_eq!(beats(store, &song(2, "x", None)), None);
        }
        assert_eq!(b.beat_correction("video").unwrap(), None);
        // Known later: it travels then.
        a.share_beat_correction("video").unwrap();
        settle(&a, &b);
        assert_eq!(b.beat_correction("video").unwrap(), Some(tap(900.)));
    }

    #[test]
    fn packing_keeps_every_kind_of_grid_and_refuses_damage() {
        let light = BeatGridMeasurement {
            method: None,
            version: 1,
            downbeat_offset_ms: Some(640.5),
            downbeat_confidence: 0.25,
            sections: vec![burrata_core::analysis_model::BeatGridSection {
                start_ms: 0.,
                bpm: 120.,
            }],
            ..grid(2, 100)
        };
        let mut gap = grid(3, 40);
        gap.beat_deltas_ms[20] = 70_000;
        let empty = BeatGridMeasurement {
            first_beat_ms: 0.,
            ..grid(3, 0)
        };
        for grid in [light, gap, empty, grid(4, 480)] {
            let packed = pack(300., &grid).unwrap();
            assert_eq!(unpack(&packed), Some((300., grid)));
            assert_eq!(unpack(&packed[..packed.len() / 2]), None);
        }
        assert_eq!(unpack(b"junk"), None);
        let mut bomb = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
        bomb.write_all(&vec![b' '; 4 * 1024 * 1024]).unwrap();
        assert_eq!(unpack(&bomb.finish().unwrap()), None);
    }

    #[test]
    fn stopped_stream_reset_uses_the_saved_encoding_and_preserves_other_encodings() {
        let (_dir, store) = open();
        let saved = song(1, "row", Some("a"));
        let other = song(1, "row", Some("b"));
        save(&store, &saved, 250., grid(3, 480));
        store.beat_sync_page("peer", "").unwrap();
        assert_eq!(beats(&store, &saved), Some(grid(3, 480)));
        store.reset_beats(&other, "tap", false).unwrap();
        let id = saved.cache_identity().unwrap();
        assert!(store
            .read_analysis_cache_record(STREAMS, &id)
            .unwrap()
            .is_some());
        assert_eq!(beats(&store, &saved), Some(grid(3, 480)));
        store
            .reset_beats(&song(1, "row", None), "tap", false)
            .unwrap();
        assert!(store
            .read_analysis_cache_record(STREAMS, &id)
            .unwrap()
            .is_none());
        assert_eq!(beats(&store, &saved), None);
    }

    #[test]
    fn upgrade_reads_clocked_grids_skipped_by_the_previous_reader() {
        let ((_a, a), (_b, b)) = (open(), open());
        let audio = song(1, "row", Some("c"));
        a.reset_beats(&audio, "tap", true).unwrap();
        a.offer_beats(&audio, 250., &grid(2, 475)).unwrap();
        let page = a.beat_sync_page("old", "").unwrap();
        let have = format!("{}:{}", page["epoch"].as_str().unwrap(), page["upto"]);
        meta_set(
            &*b.lock_connection().unwrap(),
            &format!("beats-have:fields1:{BEAT_METHOD}:sender"),
            &have,
        )
        .unwrap();
        let page = a
            .beat_sync_page("old", &b.beat_sync_position("sender").unwrap())
            .unwrap();
        b.beat_sync_apply("sender", &page).unwrap();
        assert_eq!(beats(&b, &audio), Some(grid(2, 475)));
    }

    #[test]
    fn reset_and_a_later_tap_survive_restart_analysis_and_sync_in_either_order() {
        for reverse in [false, true] {
            let ((_a, a), (_b, b)) = (open(), open());
            let audio = song(1, "a", Some("b"));
            let other = song(1, "a", Some("d"));
            let old = grid(3, 480);
            let new = grid(2, 475);
            a.offer_beats(&audio, 250., &old).unwrap();
            a.offer_beats(&other, 250., &old).unwrap();
            a.save_beat_print(&audio, 250., &old, &[1, 2, 3]).unwrap();
            set(&a, "tap", Some(tap(100.)));
            settle(&a, &b);
            let stale = b.beat_sync_page("third", "").unwrap();
            a.reset_beats(&audio, "tap", true).unwrap();
            assert_eq!(beats(&a, &audio), None);
            assert_eq!(a.beat_correction("tap").unwrap(), None);
            assert!(a.beat_prints(&other).unwrap().is_empty());
            set(&a, "tap", Some(tap(215.)));
            drop(a);
            let a = Store::open_for_test(&_a.path().join("beats.sqlite")).unwrap();
            if reverse {
                settle(&b, &a)
            } else {
                settle(&a, &b)
            }
            for store in [&a, &b] {
                store.beat_sync_apply("third", &stale).unwrap();
                assert_eq!(beats(store, &audio), None);
                assert_eq!(store.beat_correction("tap").unwrap(), Some(tap(215.)));
            }
            save(&b, &audio, 250., old.clone());
            settle(&a, &b);
            assert_eq!(beats(&a, &audio), None);
            a.offer_beats(&audio, 250., &new).unwrap();
            if reverse {
                settle(&b, &a)
            } else {
                settle(&a, &b)
            }
            for store in [&a, &b] {
                store.beat_sync_apply("third", &stale).unwrap();
                assert_eq!(beats(store, &audio), Some(new.clone()));
                assert_eq!(beats(store, &other), Some(old.clone()));
                assert_eq!(store.beat_correction("tap").unwrap(), Some(tap(215.)));
            }
        }
    }

    #[test]
    fn analyses_travel_by_audio_and_the_better_method_wins_everywhere() {
        let ((_a, a), (_b, b)) = (open(), open());
        // The same audio is another listing on the other device.
        save(&a, &song(1, "a-row", Some("e")), 250., grid(3, 480));
        save(&b, &song(2, "b-row", Some("c")), 250., grid(2, 480));
        settle(&a, &b);
        assert_eq!(
            beats(&b, &song(1, "b-other", Some("e"))),
            Some(grid(3, 480))
        );
        assert_eq!(beats(&a, &song(2, "x", Some("c"))), Some(grid(2, 480)));
        // Another encoding, another song or another length is other audio.
        assert_eq!(beats(&a, &song(2, "x", Some("d"))), None);
        assert_eq!(beats(&a, &song(3, "x", Some("c"))), None);
        assert_eq!(b.synced_beats(&song(1, "x", Some("e")), |d| d < 200.), None);

        // A longer context replaces the result on both; a shorter one does not.
        save(&a, &song(2, "x", Some("c")), 250., grid(4, 470));
        save(&b, &song(1, "x", Some("e")), 250., grid(2, 400));
        settle(&a, &b);
        for store in [&a, &b] {
            assert_eq!(beats(store, &song(1, "x", Some("e"))), Some(grid(3, 480)));
            assert_eq!(beats(store, &song(2, "x", Some("c"))), Some(grid(4, 470)));
        }

        // Two results of one level: both devices end with the same one.
        save(&a, &song(5, "x", Some("e")), 250., grid(3, 300));
        save(&b, &song(5, "y", Some("e")), 250., grid(3, 310));
        settle(&a, &b);
        assert_eq!(
            beats(&a, &song(5, "x", Some("e"))),
            beats(&b, &song(5, "x", Some("e")))
        );

        // A source that is not proven to be the song is not shared.
        let mut unproven = song(6, "x", Some("e"));
        if let AnalysisResource::Stream { playback_only, .. } = &mut unproven {
            *playback_only = true;
        }
        save(&a, &unproven, 250., grid(3, 300));
        assert_eq!(pull(&a, &b).0, 0);
    }

    #[test]
    fn corrections_travel_with_their_removal_and_the_later_edit_wins() {
        let ((_a, a), (_b, b), (_c, c)) = (open(), open(), open());
        set(&a, "song", Some(tap(1.)));
        set(&a, "song", Some(tap(900.)));
        set(&a, "gone", Some(tap(1.)));
        set(&a, "gone", None);
        settle(&a, &b);
        assert_eq!(b.beat_correction("song").unwrap(), Some(tap(900.)));
        assert_eq!(b.beat_correction("gone").unwrap(), None);
        // Through b, a third device gets it as well.
        settle(&b, &c);
        assert_eq!(c.beat_correction("song").unwrap(), Some(tap(900.)));

        // Changed on both sides apart: the later one stays, on every device.
        set(&a, "song", Some(tap(100.)));
        std::thread::sleep(std::time::Duration::from_millis(5));
        set(&c, "song", Some(tap(200.)));
        settle(&a, &b);
        settle(&b, &c);
        settle(&a, &b);
        for store in [&a, &b, &c] {
            assert_eq!(store.beat_correction("song").unwrap(), Some(tap(200.)));
        }

        // A removal reaches all, also one that still held the older edit.
        set(&b, "song", None);
        settle(&b, &c);
        settle(&a, &b);
        for store in [&a, &b, &c] {
            assert_eq!(store.beat_correction("song").unwrap(), None);
        }
        // Tapping again afterwards wins over the removal, even by a slow clock.
        set(&c, "song", Some(tap(300.)));
        c.lock_connection()
            .unwrap()
            .execute(
                "UPDATE beat_corrections SET updated_at='2020-01-01T00:00:00Z'",
                [],
            )
            .unwrap();
        settle(&b, &c);
        assert_eq!(b.beat_correction("song").unwrap(), Some(tap(300.)));
    }

    #[test]
    fn bad_items_are_skipped_and_a_new_numbering_starts_over() {
        let ((_a, a), (_b, b)) = (open(), open());
        let good = STANDARD_NO_PAD.encode(pack(250., &grid(3, 480)).unwrap());
        let level = LEVELS + 1000;
        let key = song(1, "x", Some("e")).shared_beat_key().unwrap();
        let page = json!({"epoch":"e1","upto":9,"items":[
            [0, "../etc", level, "", good],
            [0, key, level + 1, "", good],
            [0, key, level, "", "AAAA"],
            [0, key, level],
            [1, "song", 5, "dev", STANDARD_NO_PAD.encode("[1.0,5.0]")],
            [1, "song", i64::MAX, "dev", STANDARD_NO_PAD.encode("[1.0,500.0]")],
            [7, "song", 5, "dev", ""],
            "x",
            [0, key, level, "", good],
        ]});
        assert_eq!(a.beat_sync_apply("peer", &page).unwrap(), 1);
        assert_eq!(beats(&a, &song(1, "x", Some("e"))), Some(grid(3, 480)));
        assert_eq!(a.beat_correction("song").unwrap(), None);
        assert_eq!(a.beat_sync_position("peer").unwrap(), "e1:9");
        // Not a page at all: nothing moves.
        for junk in [json!(null), json!({"epoch":"e2","upto":-1,"items":[]})] {
            assert_eq!(a.beat_sync_apply("peer", &junk).unwrap(), 0);
        }
        let flood = vec![json!([0, key, level, "", good]); PAGE_ITEMS + 1];
        let flood = json!({"epoch":"e2","upto":1,"items":flood});
        assert_eq!(a.beat_sync_apply("peer", &flood).unwrap(), 0);
        assert_eq!(a.beat_sync_position("peer").unwrap(), "e1:9");

        // Each item is acceptable, all together are not.
        let large = "A".repeat(MAX_ITEM_BYTES * 4 / 3);
        let mut heavy = vec![json!([0, "0".repeat(32), level, "", large]); 5];
        heavy.push(json!([
            1,
            "song",
            5,
            "dev",
            STANDARD_NO_PAD.encode("[1.0,500.0]")
        ]));
        let heavy = json!({"epoch":"e2","upto":1,"items":heavy});
        assert!(a.beat_sync_apply("peer", &heavy).is_err());
        assert_eq!(a.beat_sync_position("peer").unwrap(), "e1:9");
        assert_eq!(a.beat_correction("song").unwrap(), None);

        // A position in another numbering, or past the end, reads from the start.
        save(&b, &song(2, "x", Some("c")), 250., grid(3, 100));
        for have in ["", "other:1", "junk"] {
            let page = b.beat_sync_page("a", have).unwrap();
            assert_eq!(page["items"].as_array().unwrap().len(), 1, "{have}");
        }
        let page = b.beat_sync_page("a", "").unwrap();
        let epoch = page["epoch"].as_str().unwrap();
        for (have, n) in [(1, 0), (0, 1), (99, 1)] {
            let page = b.beat_sync_page("a", &format!("{epoch}:{have}")).unwrap();
            assert_eq!(page["items"].as_array().unwrap().len(), n, "{have}");
        }
    }

    #[test]
    fn earlier_results_are_found_and_an_older_version_can_use_the_database() {
        let (dir, store) = open();
        store.set_beat_correction("song", Some(tap(900.))).unwrap();
        save(&store, &song(1, "x", Some("e")), 250., grid(3, 480));
        // As the version before this one left it.
        let drop_new = "DROP TRIGGER beat_note_stream_new; DROP TRIGGER beat_note_stream;
             DROP TRIGGER beat_note_asset_new; DROP TRIGGER beat_note_asset;
             DROP TRIGGER beat_note_tap_new; DROP TRIGGER beat_note_tap;
             DROP TRIGGER beat_note_tap_gone; DROP TABLE beat_sync_notes; DROP TABLE beat_sync;
             DROP TABLE beat_tap_shared;";
        store
            .lock_connection()
            .unwrap()
            .execute_batch(drop_new)
            .unwrap();
        drop(store);
        let path = dir.path().join("beats.sqlite");
        let schema = |path| -> i64 {
            Connection::open(path)
                .unwrap()
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap()
        };
        let before = schema(&path);
        let store = Store::open_for_test(&path).unwrap();
        assert_eq!(schema(&path), before);
        // As when its song is opened again.
        store.share_beat_correction("song").unwrap();
        let (_o, other) = open();
        assert_eq!(pull(&store, &other).0, 2);
        assert_eq!(beats(&other, &song(1, "y", Some("e"))), Some(grid(3, 480)));
        drop(store);
        // The version before it writes with plain SQL and knows no new table;
        // what it did is picked up afterwards.
        Connection::open(&path)
            .unwrap()
            .execute("DELETE FROM beat_corrections", [])
            .unwrap();
        let store = Store::open_for_test(&path).unwrap();
        pull(&store, &other);
        assert_eq!(other.beat_correction("song").unwrap(), None);
    }

    #[test]
    fn the_oldest_analyses_go_first_and_corrections_stay() {
        let (_a, a) = open();
        set(&a, "song", Some(tap(900.)));
        collect(&mut *a.lock_connection().unwrap(), 9).unwrap();
        for n in 0..10 {
            a.offer_beats(&song(n, "x", Some("e")), 250., &grid(3, 100))
                .unwrap();
        }
        trim(&*a.lock_connection().unwrap(), 4).unwrap();
        assert!(beats(&a, &song(5, "x", Some("e"))).is_none());
        assert!(beats(&a, &song(6, "x", Some("e"))).is_some());
        assert_eq!(a.beat_sync_page("b", "").unwrap()["items"][0][1], "song");

        // Also where nothing is ever collected or received.
        a.lock_connection()
            .unwrap()
            .execute(
                "WITH RECURSIVE n(i) AS (SELECT 100 UNION ALL SELECT i+1 FROM n WHERE i<?1+99)
                 INSERT INTO beat_sync(kind,key,seq,rank,payload) SELECT 0,printf('%032x',i),i,1,x'' FROM n",
                [MAX_RESULTS],
            )
            .unwrap();
        a.offer_beats(&song(20, "x", Some("e")), 250., &grid(3, 100))
            .unwrap();
        let rows: i64 = a
            .lock_connection()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM beat_sync WHERE kind=0", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(rows, MAX_RESULTS);
        assert!(beats(&a, &song(20, "x", Some("e"))).is_some());
        assert_eq!(a.beat_correction("song").unwrap(), Some(tap(900.)));
    }

    /// Prints what a first sync costs. `cargo test -- --ignored --nocapture first_sync`.
    #[test]
    #[ignore = "measurement"]
    fn first_sync_of_a_large_library() {
        let ((_a, a), (b_dir, b)) = (open(), open());
        let songs = 20_000;
        for n in 0..songs {
            let mut grid = grid(3, 400 + (n % 200) as u32);
            for (i, gap) in grid.beat_deltas_ms.iter_mut().enumerate() {
                *gap += 20 * ((i * 7919 + n * 104_729) % 11 / 9) as u32;
            }
            save(&a, &song(n, "x", Some("e")), 400., grid);
        }
        let start = std::time::Instant::now();
        let (items, bytes) = pull(&a, &b);
        println!(
            "{items} songs, {} bytes each on the wire, {:?} in all",
            bytes / items,
            start.elapsed()
        );
        let start = std::time::Instant::now();
        assert_eq!(pull(&a, &b).0, 0);
        println!("nothing new: {:?}", start.elapsed());
        b.lock_connection()
            .unwrap()
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .unwrap();
        let size = std::fs::metadata(b_dir.path().join("beats.sqlite")).unwrap();
        println!(
            "{} bytes per song in the receiver",
            size.len() / songs as u64
        );
    }
}
