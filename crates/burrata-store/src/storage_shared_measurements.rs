//! Small, independent items on the beats cursor. Each field has its own winner,
//! so e.g. a better tempo cannot discard a key. Never serialize a cache record
//! onto the wire: it can contain local IDs, paths, decoder proofs and waveforms.
use super::*;
use burrata_core::analysis_model::{
    validate_bpm, validate_key, BpmMeasurement, KeyMeasurement, ANALYZER_VERSION, SCHEMA_VERSION,
};
use serde::{Deserialize, Serialize};

pub(super) const BPM: i64 = 2;
pub(super) const KEY: i64 = 3;
pub(super) const LOUDNESS: i64 = 4;
pub(super) const STREAM_LEVELS: &str = "stream-loudness-v1";
const FILE_LEVELS: &str = "loudness-ebur128-output-mix-v2";
const METHOD: i64 = 1;
const SCALE: i64 = 10_000;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Level {
    integrated_lufs: f64,
    true_peak_dbtp: f64,
    sample_rate: Option<u32>,
    channels: u32,
    stereo_mix_integrated_lufs: Option<f64>,
    stereo_mix_true_peak_dbtp: Option<f64>,
    stereo_mix_matrix: Option<String>,
    stereo_mix_layout: Option<String>,
    // Only streams have a measured duration and coverage.
    duration_seconds: Option<f64>,
    heard_seconds: Option<f64>,
}

impl Level {
    fn quality(&self) -> Option<i64> {
        if !(-70.0..=0.).contains(&self.integrated_lufs)
            || !(-30.0..=12.).contains(&self.true_peak_dbtp)
            || !(1..=32).contains(&self.channels)
            || self
                .sample_rate
                .is_some_and(|r| !(8000..=768000).contains(&r))
        {
            return None;
        }
        let mix = match (
            self.stereo_mix_integrated_lufs,
            self.stereo_mix_true_peak_dbtp,
            self.stereo_mix_matrix.as_deref(),
            self.stereo_mix_layout.as_deref(),
        ) {
            (None, None, None, None) => false,
            (Some(l), Some(p), Some(m), Some(layout))
                if (-70.0..=12.).contains(&l)
                    && (-30.0..=44.).contains(&p)
                    && matches!(
                        (self.channels, m, layout),
                        (1, "web-audio-mono-to-stereo-v1", "mono")
                            | (2, "web-audio-stereo-identity-v1", "stereo")
                            | (6, "web-audio-5.1-to-stereo-v1", "5.1")
                            | (6, "web-audio-5.1-side-to-stereo-v1", "5.1(side)")
                    ) =>
            {
                true
            }
            _ => return None,
        };
        match (self.duration_seconds, self.heard_seconds) {
            (None, None) => Some(i64::from(mix)),
            (Some(d), Some(h))
                if !mix
                    && self.channels == 2
                    && self.sample_rate.is_some()
                    && (30.0..=14400.).contains(&d)
                    && (d * 0.99..=d + 1.).contains(&h)
                    && h >= 30. =>
            {
                Some((h / d * 1000.).round() as i64)
            }
            _ => None,
        }
    }
}

fn duration_ok(d: f64) -> bool {
    (8.0..=MAX_TRACK_SECONDS).contains(&d)
}

// Re-encode typed values before keeping or relaying them. This strips unknown
// fields and gives equal measurements the same byte tie-breaker.
pub(super) fn measurement(kind: i64, method: i64, bytes: &[u8]) -> Option<Row> {
    if !(1..=1000).contains(&method) || bytes.len() > 1024 {
        return None;
    }
    let (quality, payload) = match kind {
        BPM => {
            let (d, b): (f64, BpmMeasurement) = serde_json::from_slice(bytes).ok()?;
            validate_bpm(&b).ok()?;
            if !duration_ok(d) {
                return None;
            }
            (
                (b.confidence * 1000.).round() as i64,
                serde_json::to_vec(&(d, b)).ok()?,
            )
        }
        KEY => {
            let (d, k): (f64, KeyMeasurement) = serde_json::from_slice(bytes).ok()?;
            validate_key(&k).ok()?;
            if !duration_ok(d) {
                return None;
            }
            (
                i64::from(k.agreement_count),
                serde_json::to_vec(&(d, k)).ok()?,
            )
        }
        LOUDNESS => {
            let v: Level = serde_json::from_slice(bytes).ok()?;
            (v.quality()?, serde_json::to_vec(&v).ok()?)
        }
        _ => return None,
    };
    Some((method * SCALE + quality, String::new(), payload))
}

pub(super) fn incoming(kind: i64, rank: i64, origin: &str, payload: &[u8]) -> Option<Row> {
    let value = measurement(kind, rank / SCALE, payload)?;
    (origin.is_empty() && rank == value.0).then_some(value)
}

fn offer(conn: &Connection, kind: i64, key: &str, value: impl Serialize) -> Result<()> {
    let Some(new) = measurement(kind, METHOD, &serde_json::to_vec(&value).map_err(err)?) else {
        return Ok(());
    };
    if row(conn, kind, key)?.is_none_or(|old| old < new) {
        put(conn, kind, key, &new, 0)?;
    }
    Ok(())
}

pub(super) fn offer_track(conn: &Connection, key: &str, record: &WholeTrackAnalysis) -> Result<()> {
    let d = record.duration_seconds;
    if let Some(grid) = &record.beat_grid {
        put_own(conn, key, d, grid)?;
    }
    if let Some(b) = &record.bpm {
        offer(conn, BPM, key, (d, b))?;
    }
    if let Some(k) = &record.key {
        offer(conn, KEY, key, (d, k))?;
    }
    Ok(())
}

pub(super) fn file_level(conn: &Connection, id: &str) -> Result<()> {
    let found: Option<(String, String)> = conn
        .query_row(
            "SELECT file_hash,payload FROM asset_analyses a WHERE asset_id=?1 AND version=?2
         AND status='completed' AND file_hash=(SELECT hash FROM local_assets WHERE id=a.asset_id)",
            [id, FILE_LEVELS],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(err)?;
    let Some((hash, raw)) = found else {
        return Ok(());
    };
    let Some(key) = file_beat_key(&hash) else {
        return Ok(());
    };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else {
        return Ok(());
    };
    if v["schemaVersion"] != 2
        || v["analyzerVersion"]
            .as_str()
            .and_then(|v| v.split(':').next())
            != Some("ffmpeg-loudnorm-ebur128-web-audio-mix-v2")
        || v["provenance"] != "ffmpegAnalysis"
        || v["resource"]["scope"] != "track"
        || v["resource"]["members"]
            != json!([{"assetId":id,"fileHash":hash,"range":{"startSeconds":0.0,"endSeconds":null}}])
    {
        return Ok(());
    }
    offer(
        conn,
        LOUDNESS,
        &key,
        json!({
            "integratedLufs":v["integratedLufs"],"truePeakDbtp":v["truePeakDbtp"],
            "sampleRate":v["sampleRate"],"channels":v["channels"],
            "stereoMixIntegratedLufs":v["stereoMixIntegratedLufs"],"stereoMixTruePeakDbtp":v["stereoMixTruePeakDbtp"],
            "stereoMixMatrix":v["stereoMixMatrix"],"stereoMixLayout":v["stereoMixLayout"]
        }),
    )
}

pub(super) fn stream_level(conn: &Connection, id: &str) -> Result<()> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT payload FROM analysis_cache_records WHERE namespace=?1 AND cache_key=?2",
            [STREAM_LEVELS, id],
            |r| r.get(0),
        )
        .optional()
        .map_err(err)?;
    let Some(v) = raw.and_then(|s| serde_json::from_str::<Value>(&s).ok()) else {
        return Ok(());
    };
    if v["schemaVersion"] != 1
        || v["analyzerVersion"] != "r128-observed-v1"
        || v["sourceIdentitySha256"] != id
    {
        return Ok(());
    }
    let Ok(resource) = serde_json::from_value::<AnalysisResource>(v["exactAudio"].clone()) else {
        return Ok(());
    };
    if !matches!(&resource,AnalysisResource::Stream{provider,recording_id,..}
        if v["provider"]==provider.as_str() && v["recordingId"]==recording_id.as_str())
    {
        return Ok(());
    }
    let Some(key) = resource.shared_beat_key() else {
        return Ok(());
    };
    offer(
        conn,
        LOUDNESS,
        &key,
        json!({
            "integratedLufs":v["integratedLufs"],"truePeakDbtp":v["truePeakDbtp"],
            "sampleRate":v["sampleRate"],"channels":2,
            "durationSeconds":v["durationSeconds"],"heardSeconds":v["heardSeconds"]
        }),
    )
}

fn field<T: serde::de::DeserializeOwned>(
    conn: &Connection,
    kind: i64,
    key: &str,
) -> Option<(f64, T)> {
    let (rank, _, bytes) = row(conn, kind, key).ok()??;
    if rank / SCALE < METHOD {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

impl Store {
    pub fn synced_measurements(
        &self,
        resource: &AnalysisResource,
        matches: impl Fn(f64) -> bool,
    ) -> Option<WholeTrackAnalysis> {
        let key = resource.shared_beat_key()?;
        let conn = self.lock_read_connection().ok()?;
        let bpm = field(&conn, BPM, &key).filter(|(d, _)| matches(*d));
        let musical = field(&conn, KEY, &key).filter(|(d, _)| matches(*d));
        let duration_seconds = bpm
            .as_ref()
            .map(|p| p.0)
            .or_else(|| musical.as_ref().map(|p| p.0))?;
        Some(WholeTrackAnalysis {
            schema_version: SCHEMA_VERSION,
            analyzer_version: ANALYZER_VERSION.into(),
            resource: resource.clone(),
            duration_seconds,
            coverage: 1.,
            scope: "wholeTrack".into(),
            measured_at: "device-sync".into(),
            bpm: bpm.map(|p| p.1),
            key: musical.map(|p| p.1),
            waveform: None,
            beat_grid: None,
        })
    }

    pub fn synced_loudness(&self, key: &str, stream: bool) -> Option<Value> {
        let (rank, _, bytes) = row(&*self.lock_read_connection().ok()?, LOUDNESS, key).ok()??;
        let v: Level = serde_json::from_slice(&bytes).ok()?;
        if rank / SCALE < METHOD || v.duration_seconds.is_some() != stream {
            return None;
        }
        serde_json::to_value(v).ok()
    }

    pub fn offer_measurements(
        &self,
        resource: &AnalysisResource,
        record: &WholeTrackAnalysis,
    ) -> Result<()> {
        if let Some(key) = resource.shared_beat_key() {
            let conn = self.lock_connection()?;
            offer_track(&conn, &key, record)?;
            trim(&conn, MAX_RESULTS)?;
        }
        Ok(())
    }
}

// Bind a listing only after the local resolver has proved the encoding.
// This index never travels, and a replacement invalidates the sort projection.
pub(crate) fn stream_key(conn: &Connection, id: &str) -> Option<String> {
    conn.prepare_cached("SELECT key FROM beat_stream_audio WHERE id=?1")
        .ok()?
        .query_row([id], |r| r.get(0))
        .ok()
}

impl Store {
    pub fn bind_stream_audio(&self, audio: &AnalysisResource) -> Result<()> {
        if !matches!(audio, AnalysisResource::Stream { .. }) {
            return Ok(());
        }
        let Some(key) = audio.shared_beat_key() else {
            return Ok(());
        };
        let id = audio.recording_id();
        if id.len() > 512 {
            return Ok(());
        }
        let conn = self.lock_connection()?;
        if stream_key(&conn, id).as_ref() == Some(&key) {
            return Ok(());
        }
        let tx = conn.unchecked_transaction().map_err(err)?;
        tx.execute(
            "INSERT OR REPLACE INTO beat_stream_audio(id,key) VALUES(?1,?2)",
            params![id, key],
        )
        .map_err(err)?;
        tx.execute("DELETE FROM beat_stream_audio WHERE rowid<=(SELECT rowid FROM beat_stream_audio ORDER BY rowid DESC LIMIT 1 OFFSET ?1)",[MAX_RESULTS]).map_err(err)?;
        tx.execute("UPDATE catalog_listings SET sort_metadata_projection=NULL,sort_projection_revision=NULL,sort_availability_revision=NULL,sort_availability_mask=NULL WHERE id=?1",[id]).map_err(err)?;
        tx.commit().map_err(err)
    }

    pub fn bound_stream_loudness(&self, id: &str) -> Option<Value> {
        let key = stream_key(&*self.lock_read_connection().ok()?, id)?;
        self.synced_loudness(&key, true)
    }
}

pub(crate) fn index_file(conn: &Connection, id: &str, hash: &str) -> Result<()> {
    if let Some(key) = file_beat_key(hash) {
        conn.execute(
            "INSERT OR REPLACE INTO beat_sort_file VALUES(?1,?2)",
            params![id, key],
        )
        .map_err(err)?;
    }
    Ok(())
}

pub(crate) fn fill(conn: &Connection, track: &mut Track, key: Option<String>) {
    let Some(key) = key else { return };
    if track.playback_range.is_some() {
        return;
    }
    if track.bpm.is_none() && track.provenance["manualFields"].get("bpm").is_none() {
        if let Some((_, b)) = field::<BpmMeasurement>(conn, BPM, &key) {
            track.bpm = Some(b.bpm);
            copy_provenance_value(
                track,
                "bpmAnalysis",
                json!({"source":"device-sync","confidence":b.confidence}),
            );
        }
    }
    if track.key.is_none() && track.provenance["manualFields"].get("key").is_none() {
        if let Some((_, k)) = field::<KeyMeasurement>(conn, KEY, &key) {
            track.key = Some(k.key);
            copy_provenance_value(
                track,
                "keyAnalysis",
                json!({"source":"device-sync","confidence":k.confidence}),
            );
        }
    }
}
