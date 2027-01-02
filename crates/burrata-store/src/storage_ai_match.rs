//! What the AI fallback for song matching remembers. Kept apart from verified sources: nothing
//! else reads these records, and they are neither synced nor backed up.
use super::{err, params, OptionalExtension, Result, Store};
use burrata_core::models::Track;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// `library.` records are never evicted with the ordinary provider caches.
const NAMESPACE: &str = "library.ai-match.v1";
/// Who queued a song and what was spent are no caches: cleaning up must not reset them.
pub(super) const GUEST_SONGS: &str = "library.ai-guest-songs.v1";
/// At least this long, and for as long as the song stands in the saved queue.
const GUEST_SONG_DAYS: i64 = 30;
const STILL_QUEUED: &str =
    "EXISTS(SELECT 1 FROM settings WHERE settings.key='nativePlaybackQueue.v1'
    AND instr(settings.value,json_quote(provider_cache.key))>0)";
pub(super) const NOTHING: &str = "playback.ai-match-nothing.v1";
const NEXT_REQUESTS: &str = "library.ai-next-requests.v1";
const REQUESTS: &str = "library.ai-requests.v1";
pub const SOULSEEK_QUESTIONS: &str = "library.soulseek-questions.v1";
const PERMANENT: &str = "9999-12-31T23:59:59Z";
const MAX_REJECTED: usize = 20;

/// Another track of the same album: title, length and track number.
#[derive(Debug, Clone, PartialEq)]
pub struct AlbumNeighbour {
    pub title: String,
    pub seconds: f64,
    pub number: Option<u32>,
}

// The recording identity includes the service. Keep each retry separate from
// the once-per-service scheduling marker, even after metadata changes back.
fn retry_key(track_id: &str, identity: &str) -> String {
    format!("retry:{:x}:{track_id}", Sha256::digest(identity.as_bytes()))
}

/// A live guest's shared daily allowance. Missing authorization fails closed.
pub type GuestAiGate = std::sync::Arc<dyn Fn(&str, &str, bool) -> Option<u32> + Send + Sync>;

impl Store {
    pub fn set_guest_ai_gate(&self, gate: GuestAiGate) {
        *self.guest_ai.write().unwrap_or_else(|e| e.into_inner()) = Some(gate);
    }

    fn guest_ai_limit(&self, device: &str, track: &str, queued: bool) -> Option<u32> {
        let gate = self.guest_ai.read().ok()?.clone()?;
        gate(device, track, queued)
    }

    pub const AI_MATCH_UNSURE_SECONDS: u64 = 24 * 60 * 60;

    /// `{"match": {...} | null, "rejected": ["youtube:..."]}` for one song.
    pub fn ai_match_record(&self, track_id: &str) -> Result<Value> {
        Ok(self
            .get_provider_cache(NAMESPACE, track_id)?
            .unwrap_or_else(|| json!({})))
    }

    fn change_ai_match_record(
        &self,
        track_id: &str,
        change: impl FnOnce(&mut Value),
    ) -> Result<()> {
        if track_id.is_empty() || track_id.len() > 512 {
            return Err("A bounded recording ID is required".into());
        }
        let conn = self.lock_connection()?;
        let saved: Option<String> = conn
            .query_row(
                "SELECT payload FROM provider_cache WHERE namespace=?1 AND key=?2",
                params![NAMESPACE, track_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(err)?;
        let mut record = saved
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        change(&mut record);
        conn.execute(
            "INSERT INTO provider_cache(namespace,key,payload,expires_at) VALUES(?1,?2,?3,?4) ON CONFLICT(namespace,key) DO UPDATE SET payload=excluded.payload",
            params![NAMESPACE, track_id, record.to_string(), PERMANENT],
        )
        .map_err(err)?;
        Ok(())
    }

    /// One permanent refusal per song and peer file. No peer locator leaves the device.
    pub fn refuse_soulseek_file(&self, digest: &str) -> Result<()> {
        self.change_ai_match_record(&format!("soulseek-refused:{digest}"), |record| {
            record["refused"] = json!(true)
        })
    }

    pub fn soulseek_file_refused(&self, digest: &str) -> Result<bool> {
        Ok(self.ai_match_record(&format!("soulseek-refused:{digest}"))?["refused"] == true)
    }

    /// Remember the AI's choice, unless that upload was rejected in the meantime.
    pub fn remember_ai_match(
        &self,
        track_id: &str,
        candidate_id: &str,
        found: &Value,
    ) -> Result<()> {
        self.change_ai_match_record(track_id, |record| {
            let rejected = ["rejected", "rejectedByUser"].iter().any(|field| {
                record[*field]
                    .as_array()
                    .is_some_and(|ids| ids.iter().any(|id| id == candidate_id))
            });
            if !rejected {
                record["match"] = found.clone();
            }
        })
    }

    /// Forget the AI's choice and never let it choose that upload for this song again.
    /// `by_user`: the listener said it is not the right song, so the normal rules leave it out too.
    pub fn reject_ai_match(&self, track_id: &str, candidate_id: &str, by_user: bool) -> Result<()> {
        self.change_ai_match_record(track_id, |record| {
            if record["match"]["id"] == candidate_id {
                record["match"] = Value::Null;
            }
            if by_user && record["search"]["id"] == candidate_id {
                record["search"] = Value::Null;
            }
            for field in ["rejected", "rejectedByUser"] {
                if field == "rejectedByUser" && !by_user {
                    continue;
                }
                let mut ids = record[field].as_array().cloned().unwrap_or_default();
                ids.retain(|id| id != candidate_id);
                ids.push(json!(candidate_id));
                let extra = if field == "rejected" {
                    ids.len().saturating_sub(MAX_REJECTED)
                } else {
                    0
                };
                record[field] = json!(ids[extra..]);
            }
        })
    }

    /// One successful wording per track. Only the artist part can be reused across tracks.
    pub fn remember_ai_search(
        &self,
        track_id: &str,
        candidate_id: &str,
        artist_key: Option<&str>,
        title: &str,
        artist: &str,
        song: Option<&str>,
    ) -> Result<()> {
        if title.chars().count() > 200 || artist.chars().count() > 200 {
            return Ok(());
        }
        self.change_ai_match_record(track_id, |record| {
            if !record["rejectedByUser"].as_array().is_some_and(|ids|ids.iter().any(|id|id==candidate_id)) {
                record["search"] = json!({"id":candidate_id,"artistKey":artist_key,"title":title,"artist":artist,"song":song});
            }
        })
    }

    pub fn ai_search_artist(&self, key: &str) -> Result<Option<String>> {
        self.lock_read_connection()?
            .query_row(
                "SELECT json_extract(payload,'$.search.artist') FROM provider_cache
             WHERE namespace=?1 AND json_extract(payload,'$.search.artistKey')=?2
             ORDER BY rowid DESC LIMIT 1",
                params![NAMESPACE, key],
                |row| row.get(0),
            )
            .optional()
            .map_err(err)
    }

    /// The AI service (`service`) already answered that nothing fits this song.
    pub fn ai_match_found_nothing(&self, track_id: &str, service: &str) -> Result<bool> {
        Ok(self
            .get_provider_cache(NOTHING, track_id)?
            .is_some_and(|saved| saved["service"] == service))
    }

    pub fn remember_ai_match_nothing(
        &self,
        track_id: &str,
        service: &str,
        ttl_seconds: u64,
    ) -> Result<()> {
        self.remember_ai_match_refusal(track_id, service, service, ttl_seconds)
    }

    pub fn remember_ai_match_refusal(
        &self,
        track_id: &str,
        refusal_key: &str,
        billing_identity: &str,
        ttl_seconds: u64,
    ) -> Result<()> {
        // A definitive refusal can extend the scheduled debit's initial cooldown.
        // A spent retry is permanent, even if another refusal is recorded.
        let until =
            chrono::Utc::now() + chrono::Duration::seconds(ttl_seconds.min(315_576_000) as i64);
        self.lock_connection()?.execute(
            "UPDATE provider_cache SET expires_at=?3 WHERE namespace=?1 AND key=?2 AND payload='0'",
            params![NEXT_REQUESTS, retry_key(track_id, billing_identity), until.to_rfc3339()],
        ).map_err(err)?;
        self.set_provider_cache(
            NOTHING,
            track_id,
            &json!({"service":refusal_key}),
            ttl_seconds,
        )
    }

    /// Keep the requesting session for the later native lookup. Old anonymous markers fail closed.
    pub fn remember_guest_songs<'a>(&self, ids: impl IntoIterator<Item = &'a str>) -> Result<()> {
        let guest = super::guest_search_scope()
            .map(|s| s.device_id)
            .unwrap_or_default();
        self.remember_guest_songs_from(ids, &guest)
    }

    pub fn remember_guest_songs_from<'a>(
        &self,
        ids: impl IntoIterator<Item = &'a str>,
        device: &str,
    ) -> Result<()> {
        let now = chrono::Utc::now();
        let expires = (now + chrono::Duration::days(GUEST_SONG_DAYS)).to_rfc3339();
        let mut conn = self.lock_connection()?;
        let transaction = conn.transaction().map_err(err)?;
        // Nobody else removes the old ones.
        transaction
            .execute(
                &format!(
                    "DELETE FROM provider_cache WHERE namespace=?1 AND expires_at<?2 AND NOT {STILL_QUEUED}"
                ),
                params![GUEST_SONGS, now.to_rfc3339()],
            )
            .map_err(err)?;
        for id in ids {
            transaction
                .execute(
                    "INSERT INTO provider_cache(namespace,key,payload,expires_at) VALUES(?1,?2,?4,?3)
                     ON CONFLICT(namespace,key) DO UPDATE SET expires_at=excluded.expires_at,payload=excluded.payload",
                    params![GUEST_SONGS, id, expires, json!(device).to_string()],
                )
                .map_err(err)?;
        }
        transaction.commit().map_err(err)
    }

    pub fn is_guest_song(&self, track_id: &str) -> Result<bool> {
        Ok(self.guest_song_device(track_id)?.is_some())
    }

    fn guest_song_device(&self, track_id: &str) -> Result<Option<String>> {
        // Not `get_provider_cache`: that one drops a row whose time is over.
        self.lock_read_connection()?
            .query_row(
                &format!(
                    "SELECT payload FROM provider_cache WHERE namespace=?1 AND key=?2
                     AND (expires_at>?3 OR {STILL_QUEUED})"
                ),
                params![GUEST_SONGS, track_id, chrono::Utc::now().to_rfc3339()],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map(|v| v.map(|raw| serde_json::from_str(&raw).unwrap_or_default()))
            .map_err(err)
    }

    /// Preserve local usage, cooldowns, guest songs, listener refusals and Soulseek decisions.
    /// None of them travel with a backup.
    pub fn carry_ai_limits_into(&self, restored: &Store) -> Result<()> {
        let rows = {
            let conn = self.lock_read_connection()?;
            let mut statement = conn
                .prepare(
                    "SELECT namespace,key,payload,expires_at FROM provider_cache WHERE namespace IN (?1,?2,?3,?4)
                     OR (namespace=?6 AND expires_at>?7)
                     OR (namespace=?5 AND key GLOB 'soulseek-refused:*')
                     UNION ALL SELECT namespace,key,json_object('rejectedByUser',json_extract(payload,'$.rejectedByUser')),expires_at
                     FROM provider_cache WHERE namespace=?5 AND key NOT GLOB 'soulseek-refused:*' AND json_array_length(payload,'$.rejectedByUser')>0",
                )
                .map_err(err)?;
            let rows = statement
                .query_map(
                    params![
                        REQUESTS,
                        GUEST_SONGS,
                        NEXT_REQUESTS,
                        NOTHING,
                        NAMESPACE,
                        SOULSEEK_QUESTIONS,
                        chrono::Utc::now().to_rfc3339()
                    ],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                        ))
                    },
                )
                .map_err(err)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(err)?;
            rows
        };
        let mut conn = restored.lock_connection()?;
        let transaction = conn.transaction().map_err(err)?;
        for (namespace, key, payload, expires) in rows {
            transaction
                .execute(
                    "INSERT OR REPLACE INTO provider_cache(namespace,key,payload,expires_at) VALUES(?1,?2,?3,?4)",
                    params![namespace, key, payload, expires],
                )
                .map_err(err)?;
        }
        transaction.commit().map_err(err)
    }

    /// Count one automatic request of `task` against today's maximum; false when it is used up.
    pub fn spend_ai_request(&self, task: &str, maximum: u32) -> Result<bool> {
        let conn = self.lock_connection()?;
        Self::debit_ai_request(&conn, task, maximum)
    }

    /// Callers without a recording identity cannot claim a foreground retry.
    pub fn spend_ai_match_request(
        &self,
        track_id: &str,
        service: &str,
        scheduled: bool,
    ) -> Result<bool> {
        self.spend_ai_match_for_recording(track_id, service, scheduled, None)
    }

    pub fn spend_ai_match_for_recording(
        &self,
        track_id: &str,
        service: &str,
        scheduled: bool,
        identity: Option<&str>,
    ) -> Result<bool> {
        self.spend_playback_match(track_id, service, scheduled, identity, None)
    }

    // None is the owner's own request. Zero denies spending without changing remembered choices.
    fn playback_limit(
        &self,
        track: &str,
        listener: Option<&str>,
        scheduled: bool,
    ) -> Result<Option<u32>> {
        let queued = if listener.is_none() {
            self.guest_song_device(track)?
        } else {
            None
        };
        let Some(device) = listener.or(queued.as_deref()) else {
            return Ok(None);
        };
        if scheduled || device.is_empty() {
            return Ok(Some(0));
        }
        Ok(Some(
            self.guest_ai_limit(device, track, queued.is_some())
                .unwrap_or(0),
        ))
    }

    pub fn may_ask_for_playback(
        &self,
        track: &str,
        listener: Option<&str>,
        scheduled: bool,
    ) -> bool {
        matches!(
            self.playback_limit(track, listener, scheduled),
            Ok(None | Some(1..))
        )
    }

    pub fn spend_playback_match(
        &self,
        track_id: &str,
        service: &str,
        scheduled: bool,
        identity: Option<&str>,
        listener: Option<&str>,
    ) -> Result<bool> {
        let limit = self.playback_limit(track_id, listener, scheduled)?;
        if limit == Some(0) {
            return Ok(false);
        }
        let key = format!("{:x}:{}", Sha256::digest(service.as_bytes()), track_id);
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        let raw: Option<String> = tx
            .query_row(
                "SELECT value FROM settings WHERE key='application'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(err)?;
        let Some(raw) = raw else { return Ok(false) };
        let ai =
            burrata_core::models::Settings::from_persisted_value(super::decode(raw)?)?.ai_matching;
        if !ai.enabled || ai.validate().is_err() {
            return Ok(false);
        }
        // A scheduled debit survives expiry of its refusal. Allow exactly one foreground
        // debit for that recording after cooldown, including markers from older versions.
        let previous: Option<String> = tx
            .query_row(
                "SELECT payload FROM provider_cache WHERE namespace=?1 AND key=?2",
                params![NEXT_REQUESTS, key],
                |row| row.get(0),
            )
            .optional()
            .map_err(err)?;
        let retry = previous.as_deref().is_some_and(|value| value != "0");
        if scheduled && previous.is_some() {
            return Ok(false);
        }
        let (key, marker) = if retry {
            let Some(identity) = identity else {
                return Ok(false);
            };
            let marker = format!("retry:{:x}", Sha256::digest(identity.as_bytes()));
            let recording = retry_key(track_id, identity);
            let cooling: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM provider_cache WHERE namespace=?1 AND key=?2
                 AND expires_at>?3 AND json_extract(payload,'$.service')=?4)
                 OR EXISTS(SELECT 1 FROM provider_cache WHERE namespace=?5 AND key=?6 AND expires_at>?3)",
                    params![NOTHING, track_id, chrono::Utc::now().to_rfc3339(), identity, NEXT_REQUESTS, recording],
                    |row| row.get(0),
                )
                .map_err(err)?;
            if cooling || previous.as_ref() == Some(&marker) {
                return Ok(false);
            }
            (recording, "1")
        } else {
            (key, if scheduled { "1" } else { "0" })
        };

        // A guest reservation follows the recording across sessions and prompt
        // changes. Check before any debit so another caller cannot release it.
        let guest_key = identity.map(|id| retry_key(track_id, id));
        let now = chrono::Utc::now();
        if let Some(recording) = &guest_key {
            let reserved: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM provider_cache WHERE namespace=?1 AND key=?2 AND expires_at>?3)",
                params![REQUESTS, recording, now.to_rfc3339()],
                |row| row.get(0),
            ).map_err(err)?;
            if reserved {
                return Ok(false);
            }
        }
        if let Some(max) = limit {
            if !Self::debit_ai_request(&tx, "guest-match", max)? {
                return Ok(false);
            }
            if let Some(recording) = guest_key {
                let until = now + chrono::Duration::seconds(Self::AI_MATCH_UNSURE_SECONDS as i64);
                tx.execute("INSERT OR REPLACE INTO provider_cache(namespace,key,payload,expires_at) VALUES(?1,?2,'1',?3)",
                    params![REQUESTS, recording, until.to_rfc3339()]).map_err(err)?;
            }
        }
        if let Some(identity) = identity.filter(|_| scheduled) {
            // Protect even a transport failure or cancellation immediately after debit.
            let until = chrono::Utc::now()
                + chrono::Duration::seconds(Self::AI_MATCH_UNSURE_SECONDS as i64);
            tx.execute(
                "INSERT INTO provider_cache(namespace,key,payload,expires_at) VALUES(?1,?2,'0',?3)",
                params![
                    NEXT_REQUESTS,
                    retry_key(track_id, identity),
                    until.to_rfc3339()
                ],
            )
            .map_err(err)?;
        }
        tx.execute(
                "INSERT INTO provider_cache(namespace,key,payload,expires_at) VALUES(?1,?2,?3,?4)
                 ON CONFLICT(namespace,key) DO UPDATE SET payload=excluded.payload,expires_at=excluded.expires_at",
                params![NEXT_REQUESTS, key, marker, PERMANENT],
            )
            .map_err(err)?;
        tx.commit().map_err(err)?;
        Ok(true)
    }

    /// A rejected HTTP request bought no answer. Release just this song's
    /// reservations, keeping guest spending limits and ambiguous transport debits.
    pub fn release_refused_match(
        &self,
        track: &str,
        service: &str,
        identity: &str,
        refusal: &str,
        scheduled: bool,
        rejected: bool,
    ) -> Result<()> {
        let mut conn = self.lock_connection()?;
        let tx = conn.transaction().map_err(err)?;
        tx.execute("DELETE FROM provider_cache WHERE namespace=?1 AND key=?2 AND json_extract(payload,'$.service')=?3",
            params![NOTHING, track, refusal]).map_err(err)?;
        if rejected {
            tx.execute(
                "DELETE FROM provider_cache WHERE namespace IN (?1,?2) AND key=?3",
                params![NEXT_REQUESTS, REQUESTS, retry_key(track, identity)],
            )
            .map_err(err)?;
            if scheduled {
                let key = format!("{:x}:{}", Sha256::digest(service.as_bytes()), track);
                tx.execute(
                    "DELETE FROM provider_cache WHERE namespace=?1 AND key=?2 AND payload='1'",
                    params![NEXT_REQUESTS, key],
                )
                .map_err(err)?;
            }
        }
        tx.commit().map_err(err)
    }

    /// One of today's AI questions about lyrics. False when they are used up.
    pub fn spend_lyrics_match(&self, maximum: u32) -> Result<bool> {
        let conn = self.lock_connection()?;
        Self::debit_ai_request(&conn, "lyrics-match", maximum)
    }

    fn debit_ai_request(conn: &rusqlite::Connection, task: &str, maximum: u32) -> Result<bool> {
        let now = chrono::Utc::now();
        let day = format!("{task} {}", now.format("%Y-%m-%d"));
        let expires = (now + chrono::Duration::days(2)).to_rfc3339();
        // One statement, so two songs at once cannot both take the last request.
        conn.execute(
            "DELETE FROM provider_cache WHERE namespace=?1 AND expires_at<?2",
            params![REQUESTS, now.to_rfc3339()],
        )
        .map_err(err)?;
        let changed = conn
            .execute(
                "INSERT INTO provider_cache(namespace,key,payload,expires_at) SELECT ?1,?2,'1',?3 WHERE ?4>0
                 ON CONFLICT(namespace,key) DO UPDATE SET payload=CAST(CAST(payload AS INTEGER)+1 AS TEXT)
                 WHERE CAST(payload AS INTEGER)<?4",
                params![REQUESTS, day, expires, maximum],
            )
            .map_err(err)?;
        Ok(changed == 1)
    }

    /// Raw, bounded catalog rows for a playlist preview. Title is a query
    /// hint only. The caller checks edition identity and a complete set of
    /// ordinals before using anything. No hydration, writes or queue state.
    pub fn cached_album_listings(&self, track: &Track) -> Result<Vec<Track>> {
        let Some(album) = track
            .album
            .as_deref()
            .filter(|name| !name.trim().is_empty())
        else {
            return Ok(vec![]);
        };
        let quoted = serde_json::to_string(album).map_err(err)?;
        let conn = self.lock_read_connection()?;
        let mut statement = conn
            .prepare(
                "SELECT metadata FROM catalog_listings
             WHERE provider=?1 AND instr(metadata,?2)>0
               AND json_valid(metadata) AND json_extract(metadata,'$.album')=?3
             LIMIT 201",
            )
            .map_err(err)?;
        let rows = statement
            .query_map(params![track.provider, quoted, album], |row| {
                row.get::<_, String>(0)
            })
            .map_err(err)?;
        let mut found = Vec::new();
        for row in rows {
            if found.len() == 200 {
                return Ok(vec![]);
            }
            found.push(super::decode(row.map_err(err)?)?);
        }
        Ok(found)
    }

    /// Up to `limit` other tracks of this track's album that are already known here, nearest
    /// track number first. Nothing is looked up.
    pub fn album_neighbours(&self, track: &Track, limit: usize) -> Result<Vec<AlbumNeighbour>> {
        let Some(album) = track
            .album
            .as_deref()
            .filter(|album| !album.trim().is_empty())
        else {
            return Ok(Vec::new());
        };
        let conn = self.lock_read_connection()?;
        let mut statement = conn
            .prepare(
                "SELECT json_extract(metadata,'$.title'),json_extract(metadata,'$.durationSeconds'),
                        json_extract(metadata,'$.trackNumber'),json_extract(metadata,'$.artist'),
                        json_extract(metadata,'$.albumArtist')
                 FROM catalog_listings
                 WHERE provider=?1 AND id<>?2 AND instr(metadata,?4)>0
                   AND json_valid(metadata) AND json_extract(metadata,'$.album')=?3
                 LIMIT 200",
            )
            .map_err(err)?;
        // The album's name as it stands in the stored JSON: cheaper than reading every row's JSON.
        let quoted = serde_json::to_string(album).map_err(|e| e.to_string())?;
        let rows = statement
            .query_map(params![track.provider, track.id, album, quoted], |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<f64>>(1)?,
                    row.get::<_, Option<u32>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            })
            .map_err(err)?;
        // Many albums share a name ("Greatest Hits"): the artist must be the same.
        let first = |names: &str| {
            burrata_core::recording_identity::search_fold(
                names.split([',', '&', ';', '/']).next().unwrap_or(names),
            )
        };
        let wanted = [Some(track.artist.as_str()), track.album_artist.as_deref()]
            .into_iter()
            .flatten()
            .map(first)
            .filter(|name| !name.is_empty())
            .collect::<Vec<_>>();
        let mut found = Vec::<AlbumNeighbour>::new();
        for row in rows.filter_map(|row| row.ok()) {
            let (Some(title), Some(seconds), number, artist, album_artist) = row else {
                continue;
            };
            let same_artist = [artist, album_artist]
                .iter()
                .flatten()
                .any(|name| wanted.contains(&first(name)));
            if same_artist
                && seconds.is_finite()
                && seconds > 0.
                && !title.trim().is_empty()
                && !found.iter().any(|known| known.title == title)
            {
                found.push(AlbumNeighbour {
                    title,
                    seconds,
                    number,
                });
            }
        }
        found.sort_by_key(|row| {
            row.number
                .zip(track.track_number)
                .map_or(u32::MAX, |(a, b)| a.abs_diff(b))
        });
        found.truncate(limit);
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(
            &directory.path().join("ai.sqlite"),
            std::sync::Arc::new(crate::hooks::NoopStoreHooks),
        )
        .unwrap();
        (directory, store)
    }

    #[test]
    fn songs_from_guests_are_known() {
        let (_directory, store) = store();
        store.remember_guest_songs(["spotify:1"]).unwrap();
        store.remember_guest_songs(["spotify:1"]).unwrap();
        assert!(store.is_guest_song("spotify:1").unwrap());
        assert!(!store.is_guest_song("spotify:2").unwrap());
    }

    #[test]
    fn a_rejected_upload_is_forgotten_and_not_remembered_again() {
        let (_directory, store) = store();
        let found = json!({"id":"youtube:aaaaaaaaaaa"});
        store
            .remember_ai_match("spotify:1", "youtube:aaaaaaaaaaa", &found)
            .unwrap();
        assert_eq!(store.ai_match_record("spotify:1").unwrap()["match"], found);
        store
            .reject_ai_match("spotify:1", "youtube:aaaaaaaaaaa", false)
            .unwrap();
        store
            .remember_ai_match("spotify:1", "youtube:aaaaaaaaaaa", &found)
            .unwrap();
        let record = store.ai_match_record("spotify:1").unwrap();
        assert!(record["match"].is_null());
        assert_eq!(record["rejected"], json!(["youtube:aaaaaaaaaaa"]));
        assert!(record["rejectedByUser"].is_null());
        assert_eq!(store.ai_match_record("spotify:2").unwrap(), json!({}));
        // Nothing of it counts as a verified or chosen source.
        assert!(store
            .user_chosen_playback_source("spotify:1")
            .unwrap()
            .is_none());
        assert!(store.verified_source_record("spotify:1").unwrap().is_none());
    }

    #[test]
    fn maintenance_only_prunes_expired_soulseek_questions() {
        let (_dir, store) = store();
        for (key, ttl) in [("old", 0), ("rotated", 0), ("active", 3600)] {
            store
                .set_provider_cache(SOULSEEK_QUESTIONS, key, &json!(0), ttl)
                .unwrap();
        }
        store.refuse_soulseek_file("file").unwrap();
        let report = store.prune_provider_cache(1).unwrap();
        assert_eq!(report.expired_deleted, 2);
        assert_eq!(
            store
                .get_provider_cache(SOULSEEK_QUESTIONS, "active")
                .unwrap(),
            Some(json!(0))
        );
        assert!(store.soulseek_file_refused("file").unwrap());
    }

    #[test]
    fn scheduled_requests_are_service_specific_and_need_readable_settings() {
        let (_directory, store) = store();
        let spend = |service: &str, scheduled| {
            store.spend_ai_match_request("spotify:1", service, scheduled)
        };
        assert_eq!(spend("a", true).unwrap(), false);
        let mut settings = store.settings().unwrap();
        settings.ai_matching.enabled = false;
        store.save_settings(&settings).unwrap();
        assert!(!spend("a", false).unwrap());
        settings.ai_matching.enabled = true;
        store.save_settings(&settings).unwrap();
        // A foreground debit would have left a marker blocking this reservation.
        assert_eq!(spend("a", true).unwrap(), true);
        store.prune_provider_cache(1).unwrap();
        assert_eq!(spend("a", false).unwrap(), false);
        store
            .lock_connection()
            .unwrap()
            .execute(
                "UPDATE settings SET value=json_set(value,'$.aiMatching.enabled','broken')
                 WHERE key='application'",
                [],
            )
            .unwrap();
        assert!(spend("b", true).is_err());
        store.save_settings(&settings).unwrap();
        assert_eq!(spend("b", true).unwrap(), true);
        assert_eq!(spend("a", true).unwrap(), false);
        assert_eq!(spend("c", true).unwrap(), true);
    }

    #[test]
    fn scheduled_cooldown_and_one_retry_survive_restart_and_restore() {
        let (dir, original) = store();
        let mut settings = original.settings().unwrap();
        settings.ai_matching.enabled = true;
        original.save_settings(&settings).unwrap();
        assert_eq!(
            original
                .spend_ai_match_for_recording("t", "s", true, Some("identity"))
                .unwrap(),
            true
        );
        assert_eq!(
            original
                .spend_ai_match_for_recording("t", "s", false, Some("identity"))
                .unwrap(),
            false
        );
        original
            .remember_ai_match_nothing("t", "identity", 7 * 86400)
            .unwrap();
        original
            .reject_ai_match("t", "youtube:aaaaaaaaaaa", true)
            .unwrap();
        let expires: String = original
            .lock_connection()
            .unwrap()
            .query_row(
                "SELECT expires_at FROM provider_cache WHERE namespace=?1 AND key=?2",
                params![NEXT_REQUESTS, retry_key("t", "identity")],
                |row| row.get(0),
            )
            .unwrap();
        let remaining = chrono::DateTime::parse_from_rfc3339(&expires)
            .unwrap()
            .timestamp()
            - chrono::Utc::now().timestamp();
        assert!((7 * 86400 - 60..=7 * 86400).contains(&remaining));
        original.prune_provider_cache(1).unwrap();
        assert!(original.ai_match_found_nothing("t", "identity").unwrap());
        // Still exercise the independent scheduled marker if the foreground row is lost.
        original
            .lock_connection()
            .unwrap()
            .execute(
                "DELETE FROM provider_cache WHERE namespace=?1",
                params![NOTHING],
            )
            .unwrap();
        drop(original);
        let reopened = Store::open(
            &dir.path().join("ai.sqlite"),
            std::sync::Arc::new(crate::hooks::NoopStoreHooks),
        )
        .unwrap();
        let (restore_dir, restored) = store();
        restored.save_settings(&settings).unwrap();
        reopened.carry_ai_limits_into(&restored).unwrap();
        assert_eq!(
            restored.ai_match_record("t").unwrap()["rejectedByUser"],
            json!(["youtube:aaaaaaaaaaa"])
        );
        let ask = |scheduled| {
            restored
                .spend_ai_match_for_recording("t", "s", scheduled, Some("identity"))
                .unwrap()
        };
        assert_eq!(ask(false), false);
        restored
            .remember_ai_match_nothing("t", "identity", 0)
            .unwrap();
        assert_eq!(ask(true), false);
        assert_eq!(ask(false), true);
        assert_eq!(ask(false), false);
        assert_eq!(
            restored
                .spend_ai_match_for_recording("t", "s", false, Some("corrected"))
                .unwrap(),
            true
        );
        drop(restored);
        let restarted = Store::open(
            &restore_dir.path().join("ai.sqlite"),
            std::sync::Arc::new(crate::hooks::NoopStoreHooks),
        )
        .unwrap();
        assert_eq!(
            restarted
                .spend_ai_match_for_recording("t", "s", false, Some("identity"))
                .unwrap(),
            false
        );
    }

    #[test]
    fn requests_stop_at_the_daily_maximum() {
        let (_directory, store) = store();
        assert!(!store.spend_ai_request("a", 0).unwrap());
        assert!(store.spend_ai_request("a", 2).unwrap());
        assert!(store.spend_ai_request("a", 2).unwrap());
        assert!(!store.spend_ai_request("a", 2).unwrap());
        assert!(store.spend_ai_request("b", 2).unwrap());
    }

    #[test]
    fn cleaning_up_and_restarting_reset_neither_the_limit_nor_a_guests_songs() {
        let (directory, store) = store();
        assert!(store.spend_ai_request("a", 1).unwrap());
        store.remember_guest_songs(["spotify:1"]).unwrap();
        store
            .remember_ai_match_nothing("spotify:1", "x", 60)
            .unwrap();
        store.prune_provider_cache(1).unwrap();
        assert!(store.ai_match_found_nothing("spotify:1", "x").unwrap());
        drop(store);
        let store = Store::open(
            &directory.path().join("ai.sqlite"),
            std::sync::Arc::new(crate::hooks::NoopStoreHooks),
        )
        .unwrap();
        assert!(!store.spend_ai_request("a", 1).unwrap());
        assert!(store.is_guest_song("spotify:1").unwrap());
    }

    #[test]
    fn a_guests_song_stays_one_for_as_long_as_it_is_queued() {
        let (_directory, store) = store();
        store
            .remember_guest_songs(["spotify:1", "spotify:2"])
            .unwrap();
        store
            .lock_connection()
            .unwrap()
            .execute(
                "UPDATE provider_cache SET expires_at='2020-01-01T00:00:00Z' WHERE namespace=?1",
                [GUEST_SONGS],
            )
            .unwrap();
        let queue = |ids: &[&str]| {
            let tracks = ids.iter().map(|id| json!({"id":id})).collect::<Vec<_>>();
            store
                .set_json_preference("nativePlaybackQueue.v1", &json!({"tracks":tracks}))
                .unwrap();
        };
        queue(&["spotify:1", "spotify:22"]);
        assert!(store.is_guest_song("spotify:1").unwrap());
        assert!(!store.is_guest_song("spotify:2").unwrap());
        // Clearing out old ones leaves it alone, and a clean-up does too.
        store.remember_guest_songs(["spotify:3"]).unwrap();
        store.prune_provider_cache(1).unwrap();
        assert!(store.is_guest_song("spotify:1").unwrap());
        queue(&[]);
        assert!(!store.is_guest_song("spotify:1").unwrap());
        assert!(store.is_guest_song("spotify:3").unwrap());
    }

    #[test]
    fn no_match_answers_belong_to_one_service_and_expire() {
        let (_directory, store) = store();
        store
            .remember_ai_match_nothing("spotify:1", "a", 60)
            .unwrap();
        assert!(store.ai_match_found_nothing("spotify:1", "a").unwrap());
        assert!(!store.ai_match_found_nothing("spotify:1", "b").unwrap());
        store
            .remember_ai_match_nothing("spotify:2", "a", 0)
            .unwrap();
        assert!(!store.ai_match_found_nothing("spotify:2", "a").unwrap());
    }

    #[test]
    fn neighbours_come_from_the_same_artists_album_nearest_first() {
        let (_directory, store) = store();
        let song = |id: &str, artist: &str, title: &str, number: u32| Track {
            id: format!("spotify:{id}"),
            provider: "spotify".into(),
            provider_id: id.into(),
            source_url: format!("https://open.spotify.com/track/{id}"),
            artist: artist.into(),
            title: title.into(),
            album: Some("Greatest \"Hits\"".into()),
            track_number: Some(number),
            duration_seconds: Some(200.0 + f64::from(number)),
            ..Track::default()
        };
        let wanted = song("1", "Band", "One", 1);
        store
            .cache_missing_tracks(&[
                wanted.clone(),
                song("4", "Band, Guest", "Four", 4),
                song("2", "Band", "Two", 2),
                song("9", "Others", "Nine", 2),
            ])
            .unwrap();
        let found = store.album_neighbours(&wanted, 4).unwrap();
        let titles = found
            .iter()
            .map(|row| row.title.as_str())
            .collect::<Vec<_>>();
        assert_eq!(titles, ["Two", "Four"]);
        assert_eq!(found[0].seconds, 202.0);
        assert_eq!(store.album_neighbours(&wanted, 1).unwrap().len(), 1);
    }
}
