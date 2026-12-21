//! Note targets: how a track, album, artist, playlist or playlist entry maps
//! to the canonical key the store keeps its note under, plus the stacking
//! order used to show every note that applies to a playing track.
//!
//! Keys: `track` = the recording identity (so one note covers every source of
//! the same recording), or `version:<track id>` for a note bound to that one
//! source version (`versionOnly`); `artist` = `mb:<MusicBrainz artist id>` when
//! the track (or `musicbrainzId`) resolves one, else `name:<normalized primary
//! artist>`; `album` = `mb:<MusicBrainz release-group id>` when resolvable, else
//! `album:<normalized album artist>|<normalized album>`. Name keys keep working:
//! an existing note under any candidate key is the one that is read, edited and
//! deleted, and a note written under an MusicBrainz key records a name alias so
//! tracks that only know the name still find it. `playlist` = collection id;
//! `playlist_entry` = `<collection id>/<occurrence id>`; `work` = the classical
//! work key from the Composers page (`workKey`); `work_recording` = work key,
//! U+001F, recording key (`workKey` + `recordingKey`). Movements use `track`.
use crate::{
    args::{cursor_arg, optional_str_arg, usize_arg, MAX_PAGE},
    support::{dry_run_requested, planned_change},
    CommandError, ErrorCode,
};
use burrata_core::models::Track;
use burrata_store::storage::{
    notes::{
        entry_note_key, is_note_kind, is_version_key, mb_album_key, mb_artist_key_for,
        version_note_key, Note,
    },
    Store,
};
use serde_json::{json, Value};

/// Key of the note about one recording of a classical work.
pub fn work_recording_note_key(work_key: &str, recording_key: &str) -> String {
    format!("{work_key}\u{1f}{recording_key}")
}

/// Stack order shown to the user: most specific first.
pub const STACK_ORDER: [&str; 5] = ["playlist_entry", "playlist", "track", "album", "artist"];

#[derive(Debug, Clone, PartialEq)]
pub struct NoteTarget {
    pub kind: String,
    pub key: String,
    pub label: String,
}

pub use burrata_store::storage::notes::{album_key, artist_key, primary_artist};

fn track_label(track: &Track) -> String {
    format!("{} — {}", track.title, track.artist)
}

fn refs_label(track: &TrackRefs) -> String {
    format!("{} — {}", track.title, track.artist)
}

/// The track fields note keys are derived from.
#[derive(Debug, Clone)]
pub struct TrackRefs {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    /// Track provenance, the source of MusicBrainz ids for artist/album keys.
    pub provenance: Value,
}

impl From<&Track> for TrackRefs {
    fn from(track: &Track) -> Self {
        Self {
            id: track.id.clone(),
            title: track.title.clone(),
            artist: track.artist.clone(),
            album: track.album.clone(),
            album_artist: track.album_artist.clone(),
            provenance: track.provenance.clone(),
        }
    }
}

fn valid_mb_id(id: &str) -> Option<String> {
    uuid::Uuid::parse_str(id.trim())
        .ok()
        .map(|id| format!("mb:{}", id.hyphenated()))
}

/// Candidate keys of an artist/album note, preferred first: the MusicBrainz key
/// when resolvable, keys recorded as aliases of the name key, then the name key.
fn candidate_keys(
    store: &Store,
    kind: &str,
    mb: Option<String>,
    name: Option<String>,
) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    let mut push = |key: String| {
        if !keys.contains(&key) {
            keys.push(key);
        }
    };
    if let Some(mb) = mb {
        push(mb);
    }
    if let Some(name) = name {
        for alias in store.note_key_aliases(kind, &name).unwrap_or_default() {
            push(alias);
        }
        push(name);
    }
    keys
}

fn artist_candidates(
    store: &Store,
    artist: &str,
    provenance: &Value,
    mb_id: Option<&str>,
) -> Vec<String> {
    let mb = mb_id
        .and_then(valid_mb_id)
        .or_else(|| mb_artist_key_for(artist, provenance));
    candidate_keys(store, "artist", mb, artist_key(artist))
}

fn album_candidates(
    store: &Store,
    artist: &str,
    album: &str,
    provenance: &Value,
    mb_id: Option<&str>,
) -> Vec<String> {
    let mb = mb_id
        .and_then(valid_mb_id)
        .or_else(|| mb_album_key(provenance));
    candidate_keys(store, "album", mb, album_key(artist, album))
}

/// The first candidate that already has a note, else the preferred (first) one.
fn settled_key(store: &Store, kind: &str, candidates: &[String]) -> Option<String> {
    candidates
        .iter()
        .find(|key| matches!(store.get_note(kind, key), Ok(Some(_))))
        .or_else(|| candidates.first())
        .cloned()
}

/// Targets that apply to a track, most specific first. `playlist` is the
/// playlist id and optional entry occurrence the track was reached through.
pub fn targets_for_track(
    store: &Store,
    track: &Track,
    playlist: Option<(&str, Option<&str>)>,
) -> Result<Vec<NoteTarget>, CommandError> {
    targets_for_refs(store, &TrackRefs::from(track), playlist)
}

pub fn targets_for_refs(
    store: &Store,
    track: &TrackRefs,
    playlist: Option<(&str, Option<&str>)>,
) -> Result<Vec<NoteTarget>, CommandError> {
    let mut targets = Vec::new();
    if let Some((playlist_id, occurrence)) = playlist {
        if let Some(occurrence) = occurrence {
            targets.push(NoteTarget {
                kind: "playlist_entry".into(),
                key: entry_note_key(playlist_id, occurrence),
                label: refs_label(track),
            });
        }
        targets.push(playlist_target(store, playlist_id)?);
    }
    targets.extend(track_level_targets(store, track)?);
    Ok(targets)
}

/// Version, track, album and artist targets of a track, most specific first.
/// Album and artist yield every candidate key (MusicBrainz and name based).
fn track_level_targets(store: &Store, track: &TrackRefs) -> Result<Vec<NoteTarget>, CommandError> {
    let mut targets = Vec::new();
    let recording = store
        .recording_id(&track.id)
        .map_err(|_| CommandError::invalid_argument("Track not found"))?;
    targets.push(NoteTarget {
        kind: "track".into(),
        key: version_note_key(&track.id),
        label: format!("{} (this version)", refs_label(track)),
    });
    targets.push(NoteTarget {
        kind: "track".into(),
        key: recording,
        label: refs_label(track),
    });
    if let Some(album) = track.album.as_deref() {
        let artist = track.album_artist.as_deref().unwrap_or(&track.artist);
        for key in album_candidates(store, artist, album, &track.provenance, None) {
            targets.push(NoteTarget {
                kind: "album".into(),
                key,
                label: format!("{album} — {}", primary_artist(artist)),
            });
        }
    }
    for key in artist_candidates(store, &track.artist, &track.provenance, None) {
        targets.push(NoteTarget {
            kind: "artist".into(),
            key,
            label: primary_artist(&track.artist),
        });
    }
    Ok(targets)
}

fn playlist_target(store: &Store, playlist_id: &str) -> Result<NoteTarget, CommandError> {
    let collection = store
        .list_collections()
        .map_err(CommandError::failed)?
        .into_iter()
        .find(|c| c.id == playlist_id)
        .ok_or_else(|| CommandError::new(crate::ErrorCode::NotFound, "Playlist was not found"))?;
    Ok(NoteTarget {
        kind: "playlist".into(),
        key: collection.id,
        label: collection.name,
    })
}

fn text(a: &Value, key: &str, max: usize) -> Result<Option<String>, CommandError> {
    crate::args::optional_str_arg(a, key, max)
}

fn bool_flag(a: &Value, key: &str) -> Result<bool, CommandError> {
    match a.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(CommandError::invalid_argument(format!(
            "{key} must be a boolean"
        ))),
    }
}

fn track_arg(store: &Store, a: &Value) -> Result<Option<Track>, CommandError> {
    let Some(id) = text(a, "trackId", 300)? else {
        return Ok(None);
    };
    store
        .get_track(&id)
        .map_err(CommandError::failed)?
        .map(Some)
        .ok_or_else(|| CommandError::invalid_argument("Track not found"))
}

/// The playlist entry occurrence addressed by `occurrenceId`, or by the
/// 0-based `position` in the playlist's order (as `get_playlist` lists it).
fn occurrence_arg(
    store: &Store,
    playlist_id: &str,
    a: &Value,
) -> Result<Option<String>, CommandError> {
    if let Some(id) = text(a, "occurrenceId", 300)? {
        return Ok(Some(id));
    }
    let Some(position) = crate::args::usize_arg(a, "position", 1_000_000)? else {
        return Ok(None);
    };
    let mut occurrences = store
        .list_playlist_occurrences(playlist_id)
        .map_err(CommandError::failed)?;
    if occurrences.is_empty() {
        // A membership-only playlist (created before ordered occurrences, or through the
        // tools) has no entry identities yet: establish them in its current order.
        store
            .ensure_playlist_occurrence_ids(playlist_id)
            .map_err(CommandError::failed)?;
        occurrences = store
            .list_playlist_occurrences(playlist_id)
            .map_err(CommandError::failed)?;
    }
    occurrences
        .get(position)
        .map(|entry| Some(entry.occurrence_id.clone()))
        .ok_or_else(|| CommandError::invalid_argument("position is out of range"))
}

/// Resolves the single target a get/set/delete call addresses.
pub fn resolve_target(store: &Store, a: &Value) -> Result<NoteTarget, CommandError> {
    let kind =
        text(a, "kind", 30)?.ok_or_else(|| CommandError::invalid_argument("kind is required"))?;
    if !is_note_kind(&kind) {
        return Err(CommandError::invalid_argument(
            "kind must be artist, album, track, playlist, playlist_entry, work or work_recording",
        ));
    }
    let explicit = text(a, "targetKey", 600)?;
    let track = track_arg(store, a)?;
    let target = match kind.as_str() {
        "track" => {
            let version_only = bool_flag(a, "versionOnly")?;
            let key = match (explicit, &track) {
                (Some(key), _) => key,
                (None, Some(track)) if version_only => version_note_key(&track.id),
                (None, Some(track)) => store
                    .recording_id(&track.id)
                    .map_err(|_| CommandError::invalid_argument("Track not found"))?,
                _ => return Err(CommandError::invalid_argument("trackId is required")),
            };
            let mut label = track.as_ref().map(track_label).unwrap_or_default();
            if is_version_key(&key) && !label.is_empty() {
                label.push_str(" (this version)");
            }
            NoteTarget { kind, key, label }
        }
        "artist" => {
            let name = text(a, "artist", 300)?.or(track.as_ref().map(|t| t.artist.clone()));
            let provenance = track
                .as_ref()
                .map(|t| &t.provenance)
                .unwrap_or(&Value::Null);
            let mb_id = text(a, "musicbrainzId", 100)?;
            let candidates = name
                .as_deref()
                .map(|name| artist_candidates(store, name, provenance, mb_id.as_deref()))
                .unwrap_or_default();
            let key = explicit
                .or_else(|| settled_key(store, "artist", &candidates))
                .ok_or_else(|| CommandError::invalid_argument("artist or trackId is required"))?;
            NoteTarget {
                kind,
                key,
                label: name.map(|n| primary_artist(&n)).unwrap_or_default(),
            }
        }
        "album" => {
            let album = text(a, "album", 300)?.or(track.as_ref().and_then(|t| t.album.clone()));
            let artist = text(a, "albumArtist", 300)?
                .or(text(a, "artist", 300)?)
                .or(track
                    .as_ref()
                    .map(|t| t.album_artist.clone().unwrap_or_else(|| t.artist.clone())))
                .unwrap_or_default();
            let provenance = track
                .as_ref()
                .map(|t| &t.provenance)
                .unwrap_or(&Value::Null);
            let mb_id = text(a, "musicbrainzId", 100)?;
            let candidates = album
                .as_deref()
                .map(|name| album_candidates(store, &artist, name, provenance, mb_id.as_deref()))
                .unwrap_or_default();
            let key = explicit
                .or_else(|| settled_key(store, "album", &candidates))
                .ok_or_else(|| {
                    CommandError::invalid_argument("album or trackId with an album is required")
                })?;
            NoteTarget {
                kind,
                key,
                label: format!(
                    "{} — {}",
                    album.unwrap_or_default(),
                    primary_artist(&artist)
                ),
            }
        }
        "work" | "work_recording" => {
            let key = match (explicit, text(a, "workKey", 300)?) {
                (Some(key), _) => key,
                (None, Some(work)) if kind == "work" => work,
                (None, Some(work)) => {
                    let recording = text(a, "recordingKey", 300)?.ok_or_else(|| {
                        CommandError::invalid_argument("recordingKey is required")
                    })?;
                    work_recording_note_key(&work, &recording)
                }
                _ => return Err(CommandError::invalid_argument("workKey is required")),
            };
            NoteTarget {
                kind,
                key,
                label: text(a, "label", 300)?.unwrap_or_default(),
            }
        }
        "playlist" => {
            let id = text(a, "playlistId", 300)?
                .or(explicit)
                .ok_or_else(|| CommandError::invalid_argument("playlistId is required"))?;
            playlist_target(store, &id)?
        }
        _ if explicit.is_some() && text(a, "playlistId", 300)?.is_none() => NoteTarget {
            kind,
            key: explicit.unwrap_or_default(),
            label: String::new(),
        },
        _ => {
            let playlist_id = text(a, "playlistId", 300)?
                .ok_or_else(|| CommandError::invalid_argument("playlistId is required"))?;
            let occurrence = occurrence_arg(store, &playlist_id, a)?.ok_or_else(|| {
                CommandError::invalid_argument("position or occurrenceId is required")
            })?;
            let playlist = playlist_target(store, &playlist_id)?;
            NoteTarget {
                kind,
                key: entry_note_key(&playlist_id, &occurrence),
                label: format!(
                    "{} in {}",
                    track.as_ref().map(track_label).unwrap_or_default(),
                    playlist.label
                ),
            }
        }
    };
    Ok(target)
}

/// Every note that applies in a context, most specific first, each labelled
/// with its level. Used by `get_notes` and Now Playing.
pub fn applicable_notes(store: &Store, a: &Value) -> Result<Vec<Value>, CommandError> {
    let track = track_arg(store, a)?
        .ok_or_else(|| CommandError::invalid_argument("trackId is required"))?;
    let playlist = match text(a, "playlistId", 300)? {
        Some(id) => {
            // An entry note applies only if that entry holds this very track.
            let occurrence = occurrence_arg(store, &id, a)?.filter(|occurrence| {
                store
                    .list_playlist_occurrences(&id)
                    .map(|entries| {
                        entries
                            .iter()
                            .any(|e| &e.occurrence_id == occurrence && e.listing_id == track.id)
                    })
                    .unwrap_or(false)
            });
            Some((id, occurrence))
        }
        None => None,
    };
    let targets = targets_for_track(
        store,
        &track,
        playlist.as_ref().map(|(id, o)| (id.as_str(), o.as_deref())),
    )?;
    let pairs: Vec<(String, String)> = targets
        .iter()
        .map(|t| (t.kind.clone(), t.key.clone()))
        .collect();
    let notes = store
        .notes_for_targets(&pairs)
        .map_err(CommandError::failed)?;
    Ok(notes.into_iter().map(note_json).collect())
}

/// For each list row (`trackId`, `artist`, optional `album`/`albumArtist`/
/// `title`, and `position` as the 0-based playlist index), which note levels
/// exist. One batched lookup; rows whose keys cannot be derived get all false.
pub fn markers_for_rows(
    store: &Store,
    rows: &[Value],
    playlist_id: Option<&str>,
) -> Result<Vec<Value>, CommandError> {
    let occurrences = match playlist_id {
        Some(id) => store
            .list_playlist_occurrences(id)
            .map_err(CommandError::failed)?,
        None => Vec::new(),
    };
    let mut per_row = Vec::with_capacity(rows.len());
    let mut all = Vec::new();
    for row in rows {
        let field = |name: &str| row.get(name).and_then(Value::as_str).map(str::to_owned);
        let (Some(id), Some(artist)) = (field("trackId"), field("artist")) else {
            per_row.push(Vec::new());
            continue;
        };
        // MusicBrainz ids come from the stored track's provenance.
        let provenance = store
            .get_track(&id)
            .ok()
            .flatten()
            .map(|track| track.provenance)
            .unwrap_or(Value::Null);
        let refs = TrackRefs {
            id,
            title: field("title").unwrap_or_default(),
            artist,
            album: field("album"),
            album_artist: field("albumArtist"),
            provenance,
        };
        let occurrence = row
            .get("position")
            .and_then(Value::as_u64)
            .and_then(|position| occurrences.get(position as usize))
            .filter(|entry| entry.listing_id == refs.id)
            .map(|entry| entry.occurrence_id.as_str());
        // Playlist-level notes are not row markers; the playlist context only
        // locates the entry note.
        let mut targets = track_level_targets(store, &refs).unwrap_or_default();
        if let (Some(playlist), Some(occurrence)) = (playlist_id, occurrence) {
            targets.push(NoteTarget {
                kind: "playlist_entry".into(),
                key: entry_note_key(playlist, occurrence),
                label: String::new(),
            });
        }
        all.extend(targets.iter().map(|t| (t.kind.clone(), t.key.clone())));
        per_row.push(targets);
    }
    let existing = store
        .existing_note_targets(&all)
        .map_err(CommandError::failed)?;
    Ok(per_row
        .into_iter()
        .map(|targets| {
            let has_where = |kind: &str, version: Option<bool>| {
                targets.iter().any(|t| {
                    t.kind == kind
                        && version.is_none_or(|version| is_version_key(&t.key) == version)
                        && existing.contains(&(t.kind.clone(), t.key.clone()))
                })
            };
            let has = |kind: &str| has_where(kind, None);
            json!({
                "entry": has("playlist_entry"),
                "track": has_where("track", Some(false)),
                "version": has_where("track", Some(true)),
                "album": has("album"),
                "artist": has("artist"),
            })
        })
        .collect())
}

/// Turns a play/queue command's `queueSource` (`playlistId` plus the 0-based
/// playlist `positions` of its tracks, null where unknown) into the engine's
/// `queueSources`: one `{playlistId, occurrenceId}` per track. A position only
/// counts if that playlist entry holds this very track. Advisory: anything that
/// cannot be resolved is left out.
pub fn resolve_queue_sources(store: &Store, command: &mut Value) {
    let Some(source) = command
        .as_object_mut()
        .and_then(|object| object.remove("queueSource"))
    else {
        return;
    };
    let (Some(playlist_id), Some(positions), Some(tracks)) = (
        source.get("playlistId").and_then(Value::as_str),
        source.get("positions").and_then(Value::as_array),
        command.get("tracks").and_then(Value::as_array),
    ) else {
        return;
    };
    if positions.len() != tracks.len() {
        return;
    }
    let Ok(occurrences) = store.list_playlist_occurrences(playlist_id) else {
        return;
    };
    let resolved: Vec<Value> = positions
        .iter()
        .zip(tracks)
        .map(|(position, track)| {
            position
                .as_u64()
                .and_then(|position| occurrences.get(position as usize))
                .filter(|entry| track.get("id").and_then(Value::as_str) == Some(&entry.listing_id))
                .map_or(
                    Value::Null,
                    |entry| json!({"playlistId": playlist_id, "occurrenceId": entry.occurrence_id}),
                )
        })
        .collect();
    if resolved.iter().any(|value| !value.is_null()) {
        command["queueSources"] = Value::Array(resolved);
    }
}

fn invalid_or_failed(message: String) -> CommandError {
    if message.contains("empty")
        || message.contains("invalid")
        || message.contains("Unknown")
        || message.contains("Only track")
        || message.contains("position")
        || message.contains("must be")
    {
        CommandError::invalid_argument(message)
    } else if message.contains("no longer exists") || message.contains("not found") {
        CommandError::new(ErrorCode::NotFound, message)
    } else {
        CommandError::failed(message)
    }
}

/// `list_notes`: newest first, filtered by kind and text, paged by cursor.
pub fn list_notes_value(store: &Store, a: &Value) -> Result<Value, CommandError> {
    let kind = optional_str_arg(a, "kind", 30)?;
    let query = optional_str_arg(a, "query", 200)?;
    let limit = usize_arg(a, "limit", MAX_PAGE)?.unwrap_or(25).max(1);
    let offset = match cursor_arg(a)? {
        None => 0,
        Some(cursor) => cursor
            .parse::<usize>()
            .ok()
            .filter(|offset| *offset <= 1_000_000)
            .ok_or_else(|| CommandError::invalid_argument("cursor is not valid"))?,
    };
    let page = store
        .list_notes(
            kind.as_deref(),
            query.as_deref(),
            limit as u32,
            offset as u32,
        )
        .map_err(invalid_or_failed)?;
    let next = offset + page.items.len();
    Ok(json!({
        "notes": page.items.into_iter().map(|note| note_json(named_entry(store, note))).collect::<Vec<_>>(),
        "total": page.total,
        "nextCursor": if (next as u64) < page.total { Some(next.to_string()) } else { None },
    }))
}

/// An entry note saved without a name (a party history playlist's "Added by" notes) is named
/// from its entry when listed. The stored note is not rewritten.
fn named_entry(store: &Store, mut note: Note) -> Note {
    if note.target_label.is_empty() && note.target_kind == "playlist_entry" {
        if let Some((playlist_id, occurrence_id)) = note.target_key.split_once('/') {
            let track = store
                .list_playlist_occurrences(playlist_id)
                .ok()
                .and_then(|entries| {
                    entries
                        .into_iter()
                        .find(|e| e.occurrence_id == occurrence_id)
                })
                .and_then(|entry| store.get_track(&entry.listing_id).ok().flatten());
            if let (Some(track), Ok(playlist)) = (track, playlist_target(store, playlist_id)) {
                note.target_label = format!("{} in {}", track_label(&track), playlist.label);
            }
        }
    }
    note
}

/// `get_notes`: one target's note, or the stack that applies to a track.
pub fn get_notes_value(store: &Store, a: &Value) -> Result<Value, CommandError> {
    if let Some(domain) = a.get("conflictDomain") {
        let (Some(domain), Some(id), Some(index)) = (
            domain.as_str(),
            a["recordId"].as_str(),
            a["versionIndex"]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok()),
        ) else {
            return Err(CommandError::invalid_argument(
                "Expected archive domain, record ID and version index",
            ));
        };
        return Ok(
            json!({"text":store.conflict_version(domain,id,index).map_err(CommandError::failed)?}),
        );
    }
    if a.get("kind").is_some() {
        let target = resolve_target(store, a)?;
        let note = store
            .get_note(&target.kind, &target.key)
            .map_err(CommandError::failed)?;
        Ok(json!({
            "kind": target.kind,
            "targetKey": target.key,
            "note": note.map(note_json),
        }))
    } else {
        Ok(json!({"notes": applicable_notes(store, a)?}))
    }
}

pub fn set_note_value(store: &Store, a: &Value) -> Result<Value, CommandError> {
    let target = resolve_target(store, a)?;
    let body = a
        .get("body")
        .and_then(Value::as_str)
        .ok_or_else(|| CommandError::invalid_argument("body is required"))?;
    let position =
        match a.get("positionSeconds") {
            None | Some(Value::Null) => None,
            Some(value) => Some(value.as_f64().ok_or_else(|| {
                CommandError::invalid_argument("positionSeconds must be a number")
            })?),
        };
    let note = store
        .set_note(&target.kind, &target.key, &target.label, body, position)
        .map_err(invalid_or_failed)?;
    record_name_alias(store, a, &target);
    Ok(json!({"note": note_json(note)}))
}

/// A note stored under a MusicBrainz key remembers the name key of the same
/// artist/album, so tracks without MusicBrainz data still find it.
fn record_name_alias(store: &Store, a: &Value, target: &NoteTarget) {
    if !target.key.starts_with("mb:") || !matches!(target.kind.as_str(), "artist" | "album") {
        return;
    }
    let track = track_arg(store, a).ok().flatten();
    let name_key = if target.kind == "artist" {
        text(a, "artist", 300)
            .ok()
            .flatten()
            .or(track.as_ref().map(|t| t.artist.clone()))
            .and_then(|name| artist_key(&name))
    } else {
        let album = text(a, "album", 300)
            .ok()
            .flatten()
            .or(track.as_ref().and_then(|t| t.album.clone()));
        let artist = text(a, "albumArtist", 300)
            .ok()
            .flatten()
            .or(text(a, "artist", 300).ok().flatten())
            .or(track
                .as_ref()
                .map(|t| t.album_artist.clone().unwrap_or_else(|| t.artist.clone())))
            .unwrap_or_default();
        album.and_then(|album| album_key(&artist, &album))
    };
    if let Some(name_key) = name_key {
        let _ = store.add_note_key_alias(&target.kind, &name_key, &target.key);
    }
}

/// `delete_note`; with `dryRun` only reports what would be deleted.
pub fn delete_note_value(store: &Store, a: &Value) -> Result<Value, CommandError> {
    let dry_run = dry_run_requested(a)?;
    let target = resolve_target(store, a)?;
    let existing = store
        .get_note(&target.kind, &target.key)
        .map_err(CommandError::failed)?;
    if dry_run {
        return Ok(planned_change(
            "delete_note",
            json!({
                "kind": target.kind,
                "targetKey": target.key,
                "exists": existing.is_some(),
                "note": existing.map(note_json),
            }),
        ));
    }
    let deleted = store
        .delete_note(&target.kind, &target.key)
        .map_err(CommandError::failed)?;
    Ok(json!({"deleted": deleted, "kind": target.kind, "targetKey": target.key}))
}

/// For each `{artist, album}` request: whether the album has a note and how
/// many track notes belong to tracks of that album (for album-card badges).
pub fn album_note_summaries(store: &Store, albums: &[Value]) -> Result<Vec<Value>, CommandError> {
    let keys: Vec<Option<String>> = albums
        .iter()
        .map(|album| {
            let text = |name: &str| album.get(name).and_then(Value::as_str).unwrap_or("");
            album_key(text("artist"), text("album"))
        })
        .collect();
    let album_notes = store
        .existing_note_targets(
            &keys
                .iter()
                .flatten()
                .map(|key| ("album".to_owned(), key.clone()))
                .collect::<Vec<_>>(),
        )
        .map_err(CommandError::failed)?;
    let counts = store
        .track_note_album_counts(|metadata| {
            let text = |name: &str| metadata.get(name).and_then(Value::as_str);
            let album = text("album")?;
            album_key(
                text("albumArtist")
                    .filter(|v| !v.is_empty())
                    .or(text("artist"))
                    .unwrap_or(""),
                album,
            )
        })
        .map_err(CommandError::failed)?;
    Ok(keys
        .into_iter()
        .map(|key| match key {
            Some(key) => json!({
                "note": album_notes.contains(&("album".to_owned(), key.clone())),
                "trackNotes": counts.get(&key).copied().unwrap_or(0),
            }),
            None => json!({"note": false, "trackNotes": 0}),
        })
        .collect())
}

pub fn level_label(kind: &str) -> &'static str {
    match kind {
        "playlist_entry" => "Only in this playlist",
        "playlist" => "Playlist",
        "track" => "This track",
        "album" => "Album",
        "work" => "Work",
        "work_recording" => "Recording of a work",
        _ => "Artist",
    }
}

pub fn note_json(note: Note) -> Value {
    let level = if note.target_kind == "track" && is_version_key(&note.target_key) {
        "This version only"
    } else {
        level_label(&note.target_kind)
    };
    let mut value = serde_json::to_value(&note).unwrap_or_else(|_| json!({}));
    value["level"] = json!(level);
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_artist_drops_featured_credits() {
        assert_eq!(
            primary_artist("Fred again.. feat. Anderson .Paak"),
            "Fred again.."
        );
        assert_eq!(primary_artist("A, B"), "A");
        assert_eq!(primary_artist("Daft Punk (feat. Pharrell)"), "Daft Punk");
        assert_eq!(primary_artist("Simon & Garfunkel"), "Simon & Garfunkel");
    }

    #[test]
    fn keys_are_stable_across_spelling_and_case() {
        assert_eq!(artist_key("Björk"), artist_key("BJÖRK feat. Thom"));
        assert_eq!(
            album_key("Björk", "Homogenic"),
            album_key("björk feat. x", "  HOMOGENIC ")
        );
        assert_ne!(album_key("A", "X"), album_key("B", "X"));
        assert_eq!(album_key("A", "  "), None);
        assert_eq!(artist_key("   "), None);
    }

    fn store_with_track() -> (std::path::PathBuf, Store, Track) {
        let dir = std::env::temp_dir().join(format!("burrata-notes-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open(
            &dir.join("library.sqlite"),
            std::sync::Arc::new(burrata_store::hooks::NoopStoreHooks),
        )
        .unwrap();
        let track = Track {
            id: "youtube:aaaaaaaaaaa".into(),
            provider: "youtube".into(),
            provider_id: "aaaaaaaaaaa".into(),
            title: "Marea".into(),
            artist: "Fred again.. feat. The Blessed Madonna".into(),
            album: Some("Actual Life 3".into()),
            ..Track::default()
        };
        store.save_track(&track).unwrap();
        (dir, store, track)
    }

    #[test]
    fn rr6_get_one_archived_version() {
        let (_dir, store, _track) = store_with_track();
        let note = store
            .set_note("artist", "name:x", "X", "live", None)
            .unwrap();
        let args = json!({"conflictDomain":"note","recordId":note.id,"versionIndex":0});
        assert_eq!(
            get_notes_value(&store, &args).unwrap(),
            json!({"text":null})
        );
        let mut invalid = args;
        invalid["versionIndex"] = json!(-1);
        assert!(get_notes_value(&store, &invalid).is_err());
    }

    #[test]
    fn work_and_recording_notes_go_through_the_shared_tools() {
        let (_dir, store, _track) = store_with_track();
        let work = json!({"kind":"work","workKey":"rachmaninoff|c:op 18","label":"Piano Concerto No. 2","body":"about the work"});
        let saved = set_note_value(&store, &work).unwrap();
        assert_eq!(saved["note"]["targetKind"], "work");
        assert_eq!(saved["note"]["level"], "Work");
        let recording = json!({"kind":"work_recording","workKey":"rachmaninoff|c:op 18","recordingKey":"[\"\",[\"fedorova\"]]","body":"this recording"});
        let saved = set_note_value(&store, &recording).unwrap();
        assert_eq!(
            saved["note"]["targetKey"],
            work_recording_note_key("rachmaninoff|c:op 18", "[\"\",[\"fedorova\"]]")
        );
        let got = get_notes_value(
            &store,
            &json!({"kind":"work","workKey":"rachmaninoff|c:op 18"}),
        )
        .unwrap();
        assert_eq!(got["note"]["body"], "about the work");
        let listed = list_notes_value(&store, &json!({"kind":"work_recording"})).unwrap();
        assert_eq!(listed["total"], 1);
        assert!(set_note_value(&store, &json!({"kind":"work","body":"x"})).is_err());
        let deleted = delete_note_value(
            &store,
            &json!({"kind":"work","workKey":"rachmaninoff|c:op 18"}),
        )
        .unwrap();
        assert_eq!(deleted["deleted"], true);
    }

    #[test]
    fn queue_source_resolves_occurrences_and_drives_the_stack_after_a_reorder() {
        let (_dir, store, track) = store_with_track();
        let other = Track {
            id: "youtube:bbbbbbbbbbb".into(),
            provider_id: "bbbbbbbbbbb".into(),
            title: "Other".into(),
            ..track.clone()
        };
        store.save_track(&other).unwrap();
        let playlist = store.create_collection("Night").unwrap();
        store
            .replace_playlist_entries(&playlist.id, &[other.clone(), track.clone()])
            .unwrap();
        let mut command = json!({"action": "play", "index": 0,
            "tracks": [{"id": track.id}, {"id": other.id}, {"id": "elsewhere"}],
            "queueSource": {"playlistId": playlist.id, "positions": [1, 1, null]}});
        resolve_queue_sources(&store, &mut command);
        assert!(command.get("queueSource").is_none());
        let sources = command["queueSources"].as_array().unwrap();
        let occurrence = sources[0]["occurrenceId"].as_str().unwrap().to_owned();
        assert_eq!(sources[0]["playlistId"], json!(playlist.id));
        // Position 1 holds `track`, not `other`; the null row has no source.
        assert!(sources[1].is_null() && sources[2].is_null());
        // Mismatched lengths resolve nothing.
        let mut bad = json!({"tracks": [{"id": track.id}], "queueSource": {"playlistId": playlist.id, "positions": [0, 1]}});
        resolve_queue_sources(&store, &mut bad);
        assert!(bad.get("queueSources").is_none());

        let resolved = resolve_target(
            &store,
            &json!({"kind": "playlist_entry", "trackId": track.id, "playlistId": playlist.id, "occurrenceId": occurrence}),
        )
        .unwrap();
        store
            .set_note(
                &resolved.kind,
                &resolved.key,
                &resolved.label,
                "opener",
                None,
            )
            .unwrap();
        // The playlist is reordered after playback started; the occurrence
        // still finds the entry note without any view or position.
        store
            .replace_playlist_entries(&playlist.id, &[track.clone(), other])
            .unwrap();
        let notes = applicable_notes(
            &store,
            &json!({"trackId": track.id, "playlistId": playlist.id, "occurrenceId": occurrence}),
        )
        .unwrap();
        assert_eq!(notes[0]["targetKind"], "playlist_entry");
        assert_eq!(notes[0]["body"], "opener");
    }

    #[test]
    fn an_unnamed_entry_note_is_listed_under_its_track() {
        let (_dir, store, track) = store_with_track();
        let playlist = store.create_collection("Party history").unwrap();
        store
            .add_to_collection(&playlist.id, std::slice::from_ref(&track))
            .unwrap();
        store.ensure_playlist_occurrence_ids(&playlist.id).unwrap();
        let occurrence = store.list_playlist_occurrences(&playlist.id).unwrap()[0]
            .occurrence_id
            .clone();
        let key = format!("{}/{occurrence}", playlist.id);
        store
            .set_note("playlist_entry", &key, "", "Added by the host", None)
            .unwrap();
        let listed = list_notes_value(&store, &json!({})).unwrap();
        assert_eq!(
            listed["notes"][0]["targetLabel"],
            json!(format!("{} in Party history", track_label(&track)))
        );
    }

    #[test]
    fn entry_notes_work_on_a_membership_only_playlist() {
        let (dir, store, track) = store_with_track();
        let playlist = store.create_collection("Legacy").unwrap();
        store
            .add_to_collection(&playlist.id, std::slice::from_ref(&track))
            .unwrap();
        // No entry identities exist yet; addressing by position establishes them.
        let resolved = resolve_target(
            &store,
            &json!({"kind": "playlist_entry", "trackId": track.id, "playlistId": playlist.id, "position": 0}),
        )
        .unwrap();
        assert_eq!(resolved.kind, "playlist_entry");
        let missing = resolve_target(
            &store,
            &json!({"kind": "playlist_entry", "trackId": track.id, "playlistId": playlist.id, "position": 5}),
        );
        assert!(missing.is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn stack_lists_entry_playlist_track_album_artist_in_order() {
        let (dir, store, track) = store_with_track();
        let playlist = store.create_collection("Night").unwrap();
        store
            .replace_playlist_entries(&playlist.id, &[track.clone(), track.clone()])
            .unwrap();
        let args = json!({"trackId": track.id, "playlistId": playlist.id, "position": 1});
        for (kind, extra) in [
            ("artist", json!({})),
            ("album", json!({})),
            ("track", json!({})),
            ("playlist", json!({})),
            ("playlist_entry", json!({"position": 1})),
        ] {
            let mut target = json!({"kind": kind, "trackId": track.id, "playlistId": playlist.id});
            for (k, v) in extra.as_object().unwrap() {
                target[k] = v.clone();
            }
            let resolved = resolve_target(&store, &target).unwrap();
            store
                .set_note(&resolved.kind, &resolved.key, &resolved.label, kind, None)
                .unwrap();
        }
        let notes = applicable_notes(&store, &args).unwrap();
        let order: Vec<&str> = notes
            .iter()
            .map(|n| n["targetKind"].as_str().unwrap())
            .collect();
        assert_eq!(order, STACK_ORDER);
        assert_eq!(notes[0]["level"], "Only in this playlist");
        // A position holding a different track never yields its entry note.
        let wrong =
            json!({"trackId": "youtube:zzzzzzzzzzz", "playlistId": playlist.id, "position": 1});
        assert!(applicable_notes(&store, &wrong).is_err());
        // The other occurrence of the same track has no entry note.
        let other = json!({"trackId": track.id, "playlistId": playlist.id, "position": 0});
        let order: Vec<String> = applicable_notes(&store, &other)
            .unwrap()
            .iter()
            .map(|n| n["targetKind"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(order, ["playlist", "track", "album", "artist"]);
        // Outside the playlist only track/album/artist apply.
        let outside = applicable_notes(&store, &json!({"trackId": track.id})).unwrap();
        assert_eq!(outside.len(), 3);
        // The artist note is shared by a differently credited track.
        assert_eq!(
            resolve_target(&store, &json!({"kind":"artist","artist":"FRED AGAIN.."}))
                .unwrap()
                .key,
            artist_key("Fred again..").unwrap()
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn markers_report_each_level_per_row() {
        let (dir, store, track) = store_with_track();
        let playlist = store.create_collection("Night").unwrap();
        store
            .replace_playlist_entries(&playlist.id, &[track.clone(), track.clone()])
            .unwrap();
        let row = |position: Option<u64>| {
            json!({"trackId": track.id, "title": track.title, "artist": track.artist,
                   "album": track.album, "position": position})
        };
        for (kind, extra) in [
            ("track", json!({})),
            ("artist", json!({})),
            (
                "playlist_entry",
                json!({"playlistId": playlist.id, "position": 1}),
            ),
        ] {
            let mut target = json!({"kind": kind, "trackId": track.id});
            for (k, v) in extra.as_object().unwrap() {
                target[k] = v.clone();
            }
            set_note_value(
                &store,
                &json!({"kind": kind, "trackId": track.id,
                "playlistId": target.get("playlistId"), "position": target.get("position"),
                "body": "x"})
                .as_object()
                .map(|o| {
                    Value::Object(
                        o.iter()
                            .filter(|(_, v)| !v.is_null())
                            .map(|(k, v)| (k.clone(), v.clone()))
                            .collect(),
                    )
                })
                .unwrap(),
            )
            .unwrap();
        }
        // Playlist notes never show as row markers.
        set_note_value(
            &store,
            &json!({"kind":"playlist","playlistId":playlist.id,"body":"p"}),
        )
        .unwrap();
        let rows = [row(Some(0)), row(Some(1)), row(None)];
        let markers = markers_for_rows(&store, &rows, Some(&playlist.id)).unwrap();
        assert_eq!(
            markers[0],
            json!({"entry":false,"version":false,"track":true,"album":false,"artist":true})
        );
        assert_eq!(
            markers[1],
            json!({"entry":true,"version":false,"track":true,"album":false,"artist":true})
        );
        assert_eq!(markers[2]["entry"], false);
        let unknown = markers_for_rows(
            &store,
            &[json!({"trackId":"youtube:zzzzzzzzzzz","artist":"A"})],
            None,
        )
        .unwrap();
        assert_eq!(unknown[0]["track"], false);
        let deleted = delete_note_value(
            &store,
            &json!({"kind":"track","trackId":track.id,"dryRun":true}),
        )
        .unwrap();
        assert_eq!(deleted["planned"]["exists"], true);
        assert_eq!(
            delete_note_value(&store, &json!({"kind":"track","trackId":track.id})).unwrap()
                ["deleted"],
            true
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn album_summaries_count_track_notes_per_album() {
        let (dir, store, track) = store_with_track();
        set_note_value(
            &store,
            &json!({"kind":"track","trackId":track.id,"body":"t"}),
        )
        .unwrap();
        set_note_value(
            &store,
            &json!({"kind":"album","trackId":track.id,"body":"a"}),
        )
        .unwrap();
        let rows = album_note_summaries(
            &store,
            &[
                json!({"artist":"Fred again..","album":"Actual Life 3"}),
                json!({"artist":"Other","album":"Actual Life 3"}),
                json!({"artist":"x"}),
            ],
        )
        .unwrap();
        assert_eq!(rows[0], json!({"note":true,"trackNotes":1}));
        assert_eq!(rows[1], json!({"note":false,"trackNotes":0}));
        assert_eq!(rows[2], json!({"note":false,"trackNotes":0}));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn target_resolution_rejects_bad_input() {
        let (dir, store, track) = store_with_track();
        assert!(resolve_target(&store, &json!({})).is_err());
        assert!(resolve_target(&store, &json!({"kind":"genre"})).is_err());
        assert!(resolve_target(&store, &json!({"kind":"track"})).is_err());
        assert!(resolve_target(
            &store,
            &json!({"kind":"track","trackId":"youtube:zzzzzzzzzzz"})
        )
        .is_err());
        assert!(
            resolve_target(&store, &json!({"kind":"playlist","playlistId":"missing"})).is_err()
        );
        assert!(resolve_target(
            &store,
            &json!({"kind":"playlist_entry","playlistId":"missing","position":0})
        )
        .is_err());
        assert!(resolve_target(&store, &json!({"kind":"album","artist":"A"})).is_err());
        assert!(resolve_target(&store, &json!({"kind":"album","trackId":track.id})).is_ok());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn version_only_notes_bind_to_one_source_and_show_before_the_track_note() {
        let (dir, store, track) = store_with_track();
        let other = Track {
            id: "spotify:abc".into(),
            provider: "spotify".into(),
            provider_id: "abc".into(),
            ..track.clone()
        };
        store.save_track(&other).unwrap();
        let version = set_note_value(
            &store,
            &json!({"kind": "track", "trackId": track.id, "versionOnly": true, "body": "live cut"}),
        )
        .unwrap();
        assert_eq!(version["note"]["level"], "This version only");
        assert_eq!(version["note"]["targetKey"], "version:youtube:aaaaaaaaaaa");
        set_note_value(
            &store,
            &json!({"kind": "track", "trackId": track.id, "body": "about the recording"}),
        )
        .unwrap();
        // The track note and the version note are distinct notes.
        let stack = applicable_notes(&store, &json!({"trackId": track.id})).unwrap();
        let bodies: Vec<&str> = stack.iter().map(|n| n["body"].as_str().unwrap()).collect();
        assert_eq!(bodies, ["live cut", "about the recording"]);
        // Another source of the same recording shares the track note, not the version note.
        let get = get_notes_value(
            &store,
            &json!({"kind": "track", "trackId": other.id, "versionOnly": true}),
        )
        .unwrap();
        assert!(get["note"].is_null());
        let markers = markers_for_rows(
            &store,
            &[json!({"trackId": track.id, "artist": track.artist})],
            None,
        )
        .unwrap();
        assert_eq!(markers[0]["version"], true);
        assert_eq!(markers[0]["track"], true);
        // Delete addresses only the version note.
        let deleted = delete_note_value(
            &store,
            &json!({"kind": "track", "trackId": track.id, "versionOnly": true}),
        )
        .unwrap();
        assert_eq!(deleted["deleted"], true);
        assert!(
            get_notes_value(&store, &json!({"kind": "track", "trackId": track.id})).unwrap()
                ["note"]
                .is_object()
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    const MB_ARTIST: &str = "11111111-2222-4333-8444-555555555555";
    const MB_GROUP: &str = "66666666-7777-4888-9999-aaaaaaaaaaaa";

    #[test]
    fn artist_and_album_notes_prefer_musicbrainz_keys_and_keep_name_keys_working() {
        let (dir, store, track) = store_with_track();
        // A track from another source for the same artist/album with no MusicBrainz data.
        let plain = Track {
            id: "local:plain".into(),
            provider: "local".into(),
            provider_id: "plain".into(),
            artist: "Fred again..".into(),
            ..track.clone()
        };
        store.save_track(&plain).unwrap();
        // An old name-keyed note keeps being read and edited, never re-keyed.
        let old = set_note_value(
            &store,
            &json!({"kind": "artist", "artist": "Fred again..", "body": "old name note"}),
        )
        .unwrap();
        assert_eq!(old["note"]["targetKey"], "name:fred again");
        let mut mb_track = Track {
            id: "musicbrainz:rec".into(),
            provider: "musicbrainz".into(),
            provider_id: "rec".into(),
            ..track.clone()
        };
        mb_track.provenance = json!({
            "releaseGroupId": MB_GROUP,
            "artistCredits": [{"name": "Fred again..", "id": MB_ARTIST}],
        });
        store.save_track(&mb_track).unwrap();
        let edited = set_note_value(
            &store,
            &json!({"kind": "artist", "trackId": mb_track.id, "body": "edited"}),
        )
        .unwrap();
        assert_eq!(edited["note"]["targetKey"], "name:fred again");
        assert_eq!(edited["note"]["body"], "edited");
        // With no existing note an MB-resolvable track writes the MusicBrainz key
        // and records the name alias.
        let album = set_note_value(
            &store,
            &json!({"kind": "album", "trackId": mb_track.id, "body": "album note"}),
        )
        .unwrap();
        assert_eq!(album["note"]["targetKey"], format!("mb:{MB_GROUP}"));
        let plain_stack = applicable_notes(&store, &json!({"trackId": plain.id})).unwrap();
        assert!(plain_stack.iter().any(|n| n["body"] == "album note"));
        let explicit = set_note_value(
            &store,
            &json!({"kind": "artist", "artist": "Someone Else", "musicbrainzId": MB_ARTIST.to_uppercase(), "body": "x"}),
        )
        .unwrap();
        assert_eq!(explicit["note"]["targetKey"], format!("mb:{MB_ARTIST}"));
        assert!(set_note_value(
            &store,
            &json!({"kind": "artist", "artist": "Q", "musicbrainzId": "nope", "body": "x"})
        )
        .unwrap()["note"]["targetKey"]
            .as_str()
            .unwrap()
            .starts_with("name:"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
