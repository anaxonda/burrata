//! The last resort for a song the ordinary rules refused or did not find: an ordinary YouTube
//! playlist of its album, or one video of the whole album.
//!
//! The album is looked up once, beside nothing and before nothing, and kept like the mapping of
//! `youtube_music_album_crosswalk`: song to video. What plays from here is not verified. It is
//! marked, never downloaded, and never evidence for anything else.
use crate::{
    models::{Candidate, Track},
    playback_util::PlaybackDeadline,
    search_names,
    youtube_music_album_crosswalk::{self as crosswalk, CACHE},
    Store,
};
use burrata_core::{
    album_alignment::{
        mentions, names_other_version, same_song, songs_in_playlist, AlbumSong, ListedVideo,
        PlaylistText, MAX_VIDEOS,
    },
    album_in_video::{album_starts, length_fits, names_album, TimeMark},
    models::PlaybackRange,
    playback_failure::{classify, FailureCategory},
};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

#[path = "album_playlist_link.rs"]
pub mod playlist_link;

static WRITING: Mutex<()> = Mutex::new(());

const DAY: u64 = 24 * 60 * 60;
/// How long found sources are used, and how long a refused song skips the ordinary search.
const FOUND_TTL: u64 = 30 * DAY;
const NOTHING_TTL: u64 = 3 * DAY;
/// No second look for the same album this soon after a failed one, and for no album at all after
/// YouTube answered neither search.
const PAUSE_TTL: u64 = 10 * 60;
const YOUTUBE_PAUSE_TTL: u64 = 2 * 60;
const YOUTUBE: &str = "pause:youtube";
/// The user's word is no cache: a preference survives clean-up and is part of a backup.
const DECISIONS: &str = "albumSourceDecisions.v1";
const MAX_DECIDED_ALBUMS: usize = 20_000;
const MAX_REFUSED: usize = 50;
/// One look at an album. The song that led here has given up waiting long before.
const BUDGET: Duration = Duration::from_secs(90);
/// Left for getting the audio once the album has been found.
const EXTRACTION_RESERVE: Duration = Duration::from_secs(8);
const MAX_PLAYLISTS: usize = 3;
const MAX_ALBUM_VIDEOS: usize = 3;
/// Also when filtering leaves less than a full page of videos.
const MAX_PAGES: usize = 4;
/// The daily search for a better source waits until the song has started.
const RECHECK_DELAY: Duration = Duration::from_secs(20);
/// A song asked for by another catalog may be this much longer or shorter than the album's.
const SAME_SONG_SECONDS: f64 = 4.0;
pub const METADATA: &str = "albumSongSource";
/// Marks the range of a queued song that came from here, not from a chapter the user picked.
const SECTION: &str = "album-section:";

/// An album as the catalogs know it.
pub struct AlbumFacts {
    pub title: String,
    pub artists: Vec<String>,
    pub songs: Vec<Track>,
}

/// Knows the album of a song. Set by the host, which has the catalogs.
pub trait AlbumLookup: Send + Sync {
    /// Edition-scoped reads must never use the general cross-catalog resolver.
    fn spotify(&self) -> Option<Arc<crate::remote_playlists::RemotePlaylistService>> {
        None
    }

    fn album_of(&self, track: Track) -> BoxFuture<'static, Result<Option<AlbumFacts>, String>>;
}

/// Where one song of an album plays from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongSource {
    /// Place on the album, from 0.
    pub song: usize,
    pub sure: bool,
    /// A dated bilingual entry was aligned for this exact catalog occurrence.
    /// Older cache rows have no such evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    aligned_occurrence: Option<String>,
    pub video_id: String,
    pub video_title: String,
    pub video_owner: Option<String>,
    pub video_seconds: Option<f64>,
    /// Start and end inside a video of the whole album.
    pub section: Option<(f64, f64)>,
}

/// A playlist, or a video of the whole album.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumSource {
    /// `playlist` or `video`.
    pub kind: String,
    pub id: String,
    pub title: String,
    pub owner: Option<String>,
    pub songs: Vec<SongSource>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Album {
    pub title: String,
    pub artist: String,
    /// ID, title and length of every song.
    pub songs: Vec<(String, String, Option<f64>)>,
    /// Best first.
    pub sources: Vec<AlbumSource>,
    /// At least one discovery failed. Keep any usable mappings during the
    /// short retry delay without treating missing songs as negative hits.
    #[serde(default)]
    incomplete: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Decided {
    #[serde(skip_serializing_if = "Option::is_none")]
    link: Option<playlist_link::Binding>,
    chosen: Option<String>,
    refused: Vec<String>,
    // Keep the song mapping even when the discovery cache expires. A full
    // video can represent several songs, so a global video blacklist won't do.
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    recordings: HashMap<String, Vec<RefusedRecording>>,
}

#[derive(Serialize, Deserialize)]
struct RefusedRecording {
    song: (String, String, Option<f64>),
    video: String,
}

/// The ordinary rules refused a song, last at `checked` (Unix seconds).
#[derive(Serialize, Deserialize)]
struct Refusal {
    checked: i64,
}

fn album_key(track: &Track) -> Option<String> {
    let artist = track
        .album_artist
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(&track.artist);
    let album = track.album.as_deref()?;
    (!album.trim().is_empty() && !artist.trim().is_empty())
        .then(|| crosswalk::names_key(album, artist))
}

fn found_key(store: &Store, track: &Track) -> Option<String> {
    let allowed = store.settings().ok()?.album_playlist_lengths;
    Some(format!("fallback:{allowed:?}:{}", album_key(track)?))
}

fn read<T: serde::de::DeserializeOwned>(store: &Store, key: &str) -> Option<T> {
    let value = store.get_provider_cache(CACHE, key).ok().flatten()?;
    serde_json::from_value(value).ok()
}

fn decided(store: &Store, track: &Track) -> Decided {
    let mut result = album_key(track)
        .map(|key| decision_for_key(store, &key))
        .unwrap_or_default();
    // The same playlist can also surface in ordinary discovery after a
    // refusal. Apply edition-local vetoes here, never copy them to the
    // broader artist/title preference on write.
    if let Some(key) = playlist_link::edition(track) {
        let scoped = decision_for_key(store, &key);
        result.refused.extend(scoped.refused);
        result.chosen = result.chosen.filter(|id| !result.refused.contains(id));
    }
    result
}

fn decision_for_key(store: &Store, key: &str) -> Decided {
    store
        .get_json_preference(DECISIONS)
        .ok()
        .flatten()
        .and_then(|all| serde_json::from_value(all.get(key)?.clone()).ok())
        .unwrap_or_default()
}

/// What of `value` may come from a backup: IDs of playlists and videos by album.
pub fn clean_decisions(value: Value) -> Option<Value> {
    let id = |id: &String| {
        (1..=80).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    let clean: serde_json::Map<String, Value> = value
        .as_object()?
        .iter()
        .take(MAX_DECIDED_ALBUMS)
        .filter(|(key, _)| {
            key.starts_with("album:") && key.len() <= 2048 && !key.chars().any(char::is_control)
        })
        .filter_map(|(key, value)| {
            let mut decided: Decided = serde_json::from_value(value.clone()).ok()?;
            decided.link = decided.link.filter(|binding| binding.valid(key));
            decided.chosen = decided.chosen.filter(id);
            decided.refused.retain(id);
            decided.refused.truncate(MAX_REFUSED);
            decided.recordings.retain(|source, rows| {
                // At most two reviewed editions of a changed playlist can
                // contribute 120 approved uploads each to one veto.
                rows.truncate(if key.starts_with("album:edition:") {
                    240
                } else {
                    MAX_VIDEOS
                });
                rows.retain(|row| {
                    id(&row.video)
                        && row.video.len() == 11
                        && row.song.0.len() <= 300
                        && row.song.1.len() <= 1024
                        && !row
                            .song
                            .0
                            .chars()
                            .chain(row.song.1.chars())
                            .any(char::is_control)
                });
                decided.refused.contains(source) && !rows.is_empty()
            });
            Some((key.clone(), json!(decided)))
        })
        .collect();
    Some(Value::Object(clean))
}

/// What is known about the album of a song; `None` when nobody has looked.
pub fn known_album(store: &Store, track: &Track) -> Option<Album> {
    read(store, &found_key(store, track)?)
}

/// Which song of the album this is, when there is no doubt.
fn place(album: &Album, track: &Track) -> Option<usize> {
    song_index(album.songs.iter(), &album.title, track)
}

fn song_index<'a>(
    songs: impl Iterator<Item = &'a (String, String, Option<f64>)> + Clone,
    album: &str,
    track: &Track,
) -> Option<usize> {
    if let Some(place) = songs.clone().position(|song| song.0 == track.id) {
        return Some(place);
    }
    let mut same = songs.enumerate().filter(|(_, song)| {
        same_song(&track.title, &song.1)
            && !names_other_version(&track.title, &song.1, album)
            && !names_other_version(&song.1, &track.title, album)
            && match (track.duration_seconds, song.2) {
                (Some(left), Some(right)) => (left - right).abs() <= SAME_SONG_SECONDS,
                _ => false,
            }
    });
    let (place, _) = same.next()?;
    same.next().is_none().then_some(place)
}

/// The sources that have this song, for the user to choose from.
pub fn sources_of(store: &Store, track: &Track, album: &Album) -> Value {
    let decided = decided(store, track);
    let place = place(album, track);
    let used = chosen_source(store, track).map(|(source, _)| source.id);
    let rows: Vec<Value> = album
        .sources
        .iter()
        .filter(|source| !decided.refused.contains(&source.id))
        .map(|source| {
            let song = place.and_then(|place| source.songs.iter().find(|s| s.song == place));
            json!({
                "kind": source.kind, "id": source.id, "title": source.title, "owner": source.owner,
                "sure": source.songs.iter().any(|song| song.sure),
                "matched": source.songs.len(),
                "songVideo": song.map(|song| &song.video_title),
            })
        })
        .collect();
    json!({
        "title": album.title, "artist": album.artist, "songs": album.songs.len(),
        "sources": rows, "used": used, "chosen": decided.chosen,
    })
}

/// The user's choice for the album, or else the first certain source.
fn chosen_source(store: &Store, track: &Track) -> Option<(AlbumSource, SongSource)> {
    let decided = decided(store, track);
    let discovered = || discovered_source(store, track, &decided);
    if decided.chosen.is_some() {
        if let Some(pair) =
            discovered().filter(|(source, _)| Some(&source.id) == decided.chosen.as_ref())
        {
            return Some(pair);
        }
    }
    playlist_link::selected(store, track, &decided).or_else(discovered)
}

fn discovered_source(
    store: &Store,
    track: &Track,
    decided: &Decided,
) -> Option<(AlbumSource, SongSource)> {
    let album = known_album(store, track)?;
    let place = place(&album, track)?;
    let song = |source: &AlbumSource| source.songs.iter().find(|s| s.song == place).cloned();
    let chosen = album
        .sources
        .iter()
        .filter(|source| decided.chosen.as_ref() == Some(&source.id))
        .find_map(|source| Some((source.clone(), song(source)?)));
    chosen.or_else(|| {
        // Never silently substitute a changed upload from the same linked
        // playlist when its approved mapping is unavailable.
        let linked = playlist_link::reserved(store, track);
        album
            .sources
            .iter()
            .filter(|source| {
                !decided.refused.contains(&source.id) && linked.as_ref() != Some(&source.id)
            })
            .find_map(|source| {
                let song = song(source).filter(|song| song.sure)?;
                if source.kind == "playlist" {
                    if let Some(compatible) =
                        crate::playback_sources::dated_album_caption(track, &song.video_title)
                    {
                        if !compatible
                            || album.songs[place].0 != track.id
                            || song.aligned_occurrence.as_ref()? != &occurrence(track)?
                        {
                            return None;
                        }
                    }
                }
                Some((source.clone(), song))
            })
    })
}

/// Whether only the user can tell: there are sources with this song, but none is certain.
fn unsure(store: &Store, track: &Track) -> bool {
    let Some(album) = known_album(store, track) else {
        return false;
    };
    let refused = decided(store, track).refused;
    chosen_source(store, track).is_none()
        && place(&album, track).is_some_and(|place| {
            album
                .sources
                .iter()
                .filter(|source| !refused.contains(&source.id))
                .any(|source| source.songs.iter().any(|song| song.song == place))
        })
}

/// `choose` a source for the songs of this album that have none, `refuse` it ("Not the right
/// song"), or `clear` either.
pub fn decide(store: &Store, track: &Track, id: &str, decision: &str) -> Result<(), String> {
    let key = album_key(track).ok_or("This song has no album")?;
    let _writing = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    if playlist_link::change_refusal(store, track, id, decision)? {
        return Ok(());
    }
    let mut decided = decision_for_key(store, &key);
    let album = known_album(store, track);
    let known = album.as_ref().and_then(|album| {
        album
            .sources
            .iter()
            .find(|source| source.id == id)
            .map(|source| (album, source))
    });
    if known.is_none() && decision != "clear" {
        return Err("This source is no longer offered. Look for the album again.".into());
    }
    decided.refused.retain(|refused| refused != id);
    decided.chosen.take_if(|chosen| chosen == id);
    match decision {
        "choose" => decided.chosen = Some(id.to_owned()),
        "refuse" => {
            let (album, source) = known.unwrap();
            let rows = source
                .songs
                .iter()
                .filter_map(|song| {
                    Some(RefusedRecording {
                        song: album.songs.get(song.song)?.clone(),
                        video: song.video_id.clone(),
                    })
                })
                .collect();
            decided.recordings.insert(id.to_owned(), rows);
            decided.refused.push(id.to_owned());
        }
        "clear" => {}
        _ => return Err("decision must be choose, refuse or clear".into()),
    }
    save_decision(store, key, decided)
}

fn save_decision(store: &Store, key: String, mut decided: Decided) -> Result<(), String> {
    let extra = decided.refused.len().saturating_sub(MAX_REFUSED);
    decided.refused.drain(..extra);
    decided
        .recordings
        .retain(|source, _| decided.refused.contains(source));
    let mut all = match store.get_json_preference(DECISIONS)? {
        Some(Value::Object(all)) => all,
        _ => Default::default(),
    };
    if decided.chosen.is_none() && decided.refused.is_empty() && decided.link.is_none() {
        all.remove(&key);
    } else {
        if all.len() >= MAX_DECIDED_ALBUMS && !all.contains_key(&key) {
            return Err("Too many albums have a source of their own".into());
        }
        all.insert(key, json!(decided));
    }
    store.set_json_preference(DECISIONS, &Value::Object(all))
}

fn candidate(source: &AlbumSource, song: &SongSource) -> Candidate {
    let mut candidate = Candidate {
        id: format!("youtube:{}", song.video_id),
        provider: "youtube".into(),
        url: format!("https://www.youtube.com/watch?v={}", song.video_id),
        title: song.video_title.clone(),
        uploader: song.video_owner.clone(),
        duration_seconds: song.video_seconds,
        permission: "unknown".into(),
        confidence: "review".into(),
        source_metadata: Some(json!({ METADATA: {
            "kind": source.kind, "id": source.id, "title": source.title, "owner": source.owner,
            "videoId": song.video_id, "section": song.section,
        }})),
        ..Candidate::default()
    };
    if source.kind == playlist_link::KIND {
        let meta = &mut candidate.source_metadata.as_mut().unwrap()[METADATA];
        meta["kind"] = json!("playlist");
        meta["linked"] = json!(true);
    }
    crate::radio_song::mark_unverified(&mut candidate);
    candidate
}

// ---------------------------------------------------------------------------------------------
// Playback

/// The playlist or video of the album a candidate came from, when it came from here.
pub fn album_source(candidate: &Candidate) -> Option<&Value> {
    let source = &candidate.source_metadata.as_ref()?[METADATA];
    source.is_object().then_some(source)
}

/// Whether a candidate came from here: not verified, only to listen to.
pub fn is_album_match(candidate: &Candidate) -> bool {
    album_source(candidate).is_some()
}

/// The videos of this song in the sources the user refused for its album: nothing that searches
/// by itself takes those for this song, whoever finds them.
pub(crate) fn refused_videos(store: &Store, track: &Track) -> Vec<String> {
    let decision = decided(store, track);
    let mut videos = playlist_link::refused(store, track);
    if decision.refused.is_empty() {
        return videos.into_iter().collect();
    }
    for rows in decision.recordings.values() {
        if let Some(index) = song_index(
            rows.iter().map(|row| &row.song),
            track.album.as_deref().unwrap_or_default(),
            track,
        ) {
            videos.insert(format!("youtube:{}", rows[index].video));
        }
    }
    // Older decisions only have source IDs. Also exclude any replacements
    // discovered in those playlists since the decision.
    if let Some(album) = known_album(store, track) {
        let place = place(&album, track);
        videos.extend(
            album
                .sources
                .iter()
                .filter(|source| decision.refused.contains(&source.id))
                .flat_map(|source| &source.songs)
                .filter(|song| Some(song.song) == place)
                .map(|song| format!("youtube:{}", song.video_id)),
        );
    }
    videos.into_iter().collect()
}

fn refused_key(track: &Track) -> String {
    format!("refused:{}", track.id)
}

/// The source of a song that the ordinary rules refused not long ago, so that they need not run
/// again first.
pub(crate) fn remembered(store: &Store, track: &Track) -> Option<Candidate> {
    read::<Refusal>(store, &refused_key(track))?;
    chosen_source(store, track).map(|(source, song)| candidate(&source, &song))
}

fn note_checked(store: &Store, track: &Track) {
    let refusal = Refusal {
        checked: chrono::Utc::now().timestamp(),
    };
    let _ = store.set_provider_cache(CACHE, &refused_key(track), &json!(refusal), FOUND_TTL);
}

/// Whether the ordinary rules last refused this song more than a day ago. Says so once a day.
fn take_daily_check(store: &Store, track: &Track) -> bool {
    let due = read::<Refusal>(store, &refused_key(track))
        .is_some_and(|last| chrono::Utc::now().timestamp() - last.checked >= DAY as i64);
    if due {
        note_checked(store, track);
    }
    due
}

/// A remembered source plays at once, but must not keep a better one away: once a day, after such
/// a play has started, `search` runs beside it. What it verifies is saved as the song's source and
/// plays from the next time on.
pub(crate) fn recheck<F>(store: &Store, track: &Track, search: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    if take_daily_check(store, track) {
        burrata_core::rt::spawn(async move {
            tokio::time::sleep(RECHECK_DELAY).await;
            search.await;
        });
    }
}

/// The same, as text that changes with the source.
pub fn playing_from(store: &Store, track: &Track) -> Option<String> {
    remembered(store, track).and_then(|source| serde_json::to_string(&source.source_metadata).ok())
}

/// Only "nothing fits" leads here; a lost connection or a timeout says nothing about the song.
pub(crate) fn refused(error: &str) -> bool {
    matches!(
        classify(error).category,
        FailureCategory::NoMatch | FailureCategory::RecordingIdentityMismatch
    )
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LookupOutcome {
    NotAttempted,
    Unavailable,
    Paused,
    Pending,
    Failed,
    NoMatch,
    Ambiguous,
    Refused,
    Matched,
}

#[cfg(test)]
pub(crate) async fn find(
    store: &Arc<Store>,
    lookup: Arc<dyn AlbumLookup>,
    track: &Track,
    remaining: Duration,
) -> Option<Candidate> {
    find_traced(store, lookup, track, remaining, None).await.0
}

fn lookup_result(
    store: &Store,
    track: &Track,
    album: &Album,
) -> (Option<Candidate>, LookupOutcome) {
    let Some(slot) = place(album, track) else {
        return (None, LookupOutcome::Unavailable);
    };
    if let Some(source) = remembered(store, track) {
        return (Some(source), LookupOutcome::Matched);
    }
    if unsure(store, track) {
        return (None, LookupOutcome::Ambiguous);
    }
    let refused = decided(store, track).refused;
    if album
        .sources
        .iter()
        .any(|s| refused.contains(&s.id) && s.songs.iter().any(|row| row.song == slot))
    {
        return (None, LookupOutcome::Refused);
    }
    if album.incomplete {
        return (None, LookupOutcome::Failed);
    }
    (None, LookupOutcome::NoMatch)
}

/// The look goes on after the song has given up. A pending wait is not a
/// failed discovery. Its eventual result has the same resolution ID.
pub(crate) async fn find_traced(
    store: &Arc<Store>,
    lookup: Arc<dyn AlbumLookup>,
    track: &Track,
    remaining: Duration,
    trace: Option<&crate::playback_sources::SourceTrace>,
) -> (Option<Candidate>, LookupOutcome, bool) {
    note_checked(store, track);
    playlist_link::refresh_missing(store, &lookup, track);
    if let Some(candidate) = remembered(store, track) {
        note_unsure(&track.id, false);
        return (Some(candidate), LookupOutcome::Matched, true);
    }
    let Some(key) = found_key(store, track) else {
        return (None, LookupOutcome::Unavailable, false);
    };
    let (candidate, outcome, cached) = if let Some(album) = known_album(store, track) {
        let (candidate, outcome) = lookup_result(store, track, &album);
        (candidate, outcome, true)
    } else {
        if paused(store, &key) {
            return (None, LookupOutcome::Paused, false);
        }
        let (store, track, trace) = (store.clone(), track.clone(), trace.cloned());
        let task = burrata_core::rt::spawn(async move {
            let (candidate, outcome) = match look(&store, lookup, &track, false).await {
                Ok(album) => lookup_result(&store, &track, &album),
                Err(_) => (None, LookupOutcome::Failed),
            };
            if let Some(trace) = trace {
                trace.event(
                    "album_lookup_complete",
                    "other",
                    json!({"albumOutcome":outcome}),
                );
            }
            (candidate, outcome)
        });
        let patience = remaining
            .saturating_sub(EXTRACTION_RESERVE)
            .min(Duration::from_millis(500));
        match tokio::time::timeout(patience, task).await {
            Ok(Ok((candidate, outcome))) => (candidate, outcome, false),
            Ok(Err(_)) => (None, LookupOutcome::Failed, false),
            Err(_) => (None, LookupOutcome::Pending, false),
        }
    };
    note_unsure(&track.id, outcome == LookupOutcome::Ambiguous);
    (candidate, outcome, cached)
}

fn unsure_songs() -> &'static Mutex<HashSet<String>> {
    static SONGS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    SONGS.get_or_init(Default::default)
}

fn note_unsure(track_id: &str, unsure: bool) {
    let Ok(mut songs) = unsure_songs().lock() else {
        return;
    };
    songs.remove(track_id);
    if unsure {
        if songs.len() >= 200 {
            songs.clear();
        }
        songs.insert(track_id.to_owned());
    }
}

/// Whether a song that just failed has sources for the user to judge.
pub fn left_to_the_user(track_id: &str) -> bool {
    unsure_songs()
        .lock()
        .is_ok_and(|songs| songs.contains(track_id))
}

/// Extraction replaces what is known about a candidate; keep where this one came from.
pub(crate) fn mark(candidate: Option<&mut Candidate>, chosen: &Candidate) {
    let (Some(candidate), Some(source)) = (candidate, chosen.source_metadata.as_ref()) else {
        return;
    };
    let metadata = candidate.source_metadata.get_or_insert_with(|| json!({}));
    if !metadata.is_object() {
        *metadata = json!({});
    }
    metadata[METADATA] = source[METADATA].clone();
    crate::radio_song::mark_unverified(candidate);
}

/// `candidate` with its mark, when it came from here: a refreshed address replaces what is known
/// about a candidate but proves nothing new about it.
pub(crate) fn marked(store: &Store, track: &Track, playing: &Candidate) -> Option<Candidate> {
    // Use the host's mapping on refresh, including when a caller supplied
    // metadata without the stricter linked-playlist marker.
    if let Some((source, song)) = chosen_source(store, track) {
        if playing.id == format!("youtube:{}", song.video_id) {
            return Some(candidate(&source, &song));
        }
    }
    is_album_match(playing).then(|| playing.clone())
}

/// Whether `candidate` may still play for this song: not after the user refused its source.
pub fn still_used(store: &Store, track: &Track, candidate: &Candidate) -> bool {
    !is_album_match(candidate) || is_source_of(store, track, candidate)
}

/// Whether this is what the song plays from here, so that a refreshed address needs no proof that
/// it is the recording. The mark alone may come from outside.
pub(crate) fn is_source_of(store: &Store, track: &Track, candidate: &Candidate) -> bool {
    if album_source(candidate).is_some_and(|m| m["linked"] == true) {
        return playlist_link::still_selected(store, track, candidate);
    }
    source_of(store, track, &candidate.id).is_some()
        && !refused_videos(store, track).contains(&candidate.id)
}

/// The playlist or video this upload plays from for the song, if it does.
pub(crate) fn source_of(store: &Store, track: &Track, candidate_id: &str) -> Option<String> {
    chosen_source(store, track)
        .filter(|(_, song)| candidate_id == format!("youtube:{}", song.video_id))
        .map(|(source, _)| source.id)
}

/// The song itself, without the part of a video it was last played from.
pub fn take_section(track: &mut Track) -> Option<PlaybackRange> {
    track
        .playback_range
        .take_if(|range| range.chapter_id.starts_with(SECTION))
}

/// The part of the video that is the song. A fresh address of the same video says nothing about
/// parts: `last` is the one it had.
pub fn section_range(
    candidate: Option<&Candidate>,
    last: Option<PlaybackRange>,
) -> Option<PlaybackRange> {
    let candidate = candidate?;
    let Some(source) = candidate
        .source_metadata
        .as_ref()
        .and_then(|metadata| metadata.get(METADATA))
    else {
        return last.filter(|last| last.parent_track_id == candidate.id);
    };
    let (start_time, end_time) = serde_json::from_value(source["section"].clone()).ok()?;
    Some(PlaybackRange {
        parent_track_id: candidate.id.clone(),
        chapter_id: format!("{SECTION}{}", source["videoId"].as_str()?),
        source_url: candidate.url.clone(),
        start_time,
        end_time,
        parent_title: source["title"].as_str()?.to_owned(),
        parent_duration_seconds: candidate.duration_seconds,
    })
}

// ---------------------------------------------------------------------------------------------
// The look for an album

fn paused(store: &Store, key: &str) -> bool {
    [YOUTUBE.to_owned(), format!("pause:{key}")]
        .iter()
        .any(|key| read::<bool>(store, key).is_some())
}

/// One look per album at a time: the second song of an album waits for the answer of the first,
/// songs of other albums do not.
fn album_turn(key: &str) -> Arc<tokio::sync::Mutex<()>> {
    type Turns = HashMap<String, Arc<tokio::sync::Mutex<()>>>;
    static TURNS: OnceLock<Mutex<Turns>> = OnceLock::new();
    let turns = TURNS.get_or_init(Default::default);
    let mut turns = turns.lock().unwrap_or_else(|e| e.into_inner());
    turns.retain(|_, turn| Arc::strong_count(turn) > 1);
    turns.entry(key.to_owned()).or_default().clone()
}

/// Look for the album of a song, once, and keep the answer. An incomplete look that found nothing
/// is no answer; the next one waits a while, unless the user asked for it (`asked`).
pub async fn look(
    store: &Store,
    lookup: Arc<dyn AlbumLookup>,
    track: &Track,
    asked: bool,
) -> Result<Album, String> {
    let key = found_key(store, track).ok_or("This song has no album")?;
    let turn = album_turn(&key);
    let _turn = turn.lock().await;
    if let Some(album) = known_album(store, track) {
        return Ok(album);
    }
    if !asked && paused(store, &key) {
        return Err("YouTube could not be searched for the album a moment ago".into());
    }
    let found = look_now(store, lookup, track, &key).await;
    if found.is_err() {
        let _ = store.set_provider_cache(CACHE, &format!("pause:{key}"), &json!(true), PAUSE_TTL);
    }
    found
}

async fn look_now(
    store: &Store,
    lookup: Arc<dyn AlbumLookup>,
    track: &Track,
    key: &str,
) -> Result<Album, String> {
    let look = async {
        let Some(facts) = lookup.album_of(track.clone()).await? else {
            return Ok((Album::default(), true));
        };
        let names = known_names(store, &facts, track);
        let songs = songs_of(&facts.songs);
        let mut album = Album {
            title: facts.title.clone(),
            artist: facts.artists.first().cloned().unwrap_or_default(),
            songs: std::iter::zip(&facts.songs, &songs)
                .map(|(track, song)| (track.id.clone(), song.title.clone(), song.seconds))
                .collect(),
            sources: Vec::new(),
            incomplete: false,
        };
        if names.artists.is_empty() || place(&album, track).is_none() {
            return Ok((album, true));
        }
        // The certain playlist comes first; the video is only needed for songs it does not have.
        let (sources, mut complete) = playlists(store, &names, &songs, &facts.songs)
            .await
            .unwrap_or_default();
        album.sources = sources;
        let certain = |song| {
            let mut all = album.sources.iter().flat_map(|source| &source.songs);
            all.any(|found: &SongSource| found.sure && found.song == song)
        };
        if !(0..songs.len()).all(certain) {
            match video(store, &names, &songs).await {
                Ok(found) => album.sources.extend(found),
                Err(_) => {
                    if !complete {
                        let _ = store.set_provider_cache(
                            CACHE,
                            YOUTUBE,
                            &json!(true),
                            YOUTUBE_PAUSE_TTL,
                        );
                    }
                    complete = false;
                }
            }
        }
        album.incomplete = !complete;
        Ok::<_, String>((album, complete))
    };
    let (album, complete) = tokio::time::timeout(BUDGET, look)
        .await
        .map_err(|_| "Looking for the album on YouTube took too long".to_owned())??;
    if album.sources.is_empty() && !complete {
        return Err("YouTube could not be searched for the album".into());
    }
    let keep = if !complete {
        PAUSE_TTL
    } else if album.sources.is_empty() {
        NOTHING_TTL
    } else {
        FOUND_TTL
    };
    store.set_provider_cache(CACHE, key, &json!(album), keep)?;
    Ok(album)
}

/// Every known spelling of the artist and of the album title.
struct Names {
    artists: Vec<String>,
    albums: Vec<String>,
}

fn refs(names: &[String]) -> Vec<&str> {
    names.iter().map(String::as_str).collect()
}

fn known_names(store: &Store, facts: &AlbumFacts, track: &Track) -> Names {
    let credited = track.album_artist.as_deref().unwrap_or(&track.artist);
    let mut names = facts.artists.clone();
    names.extend(
        search_names::cached_track_artist_names(store, track, credited)
            .into_iter()
            .map(|name| name.name),
    );
    let mut artists: Vec<String> = Vec::new();
    for name in names.iter().flat_map(|name| search_names::spellings(name)) {
        // "Various Artists" names nobody.
        if name.chars().filter(|c| c.is_alphanumeric()).count() >= 2
            && !name.to_lowercase().starts_with("various")
            && !artists.contains(&name)
            && artists.len() < 24
        {
            artists.push(name);
        }
    }
    Names {
        artists,
        albums: search_names::spellings(&facts.title),
    }
}

fn songs_of(tracks: &[Track]) -> Vec<AlbumSong> {
    tracks
        .iter()
        .map(|track| AlbumSong {
            title: match track.version.as_deref().filter(|v| !v.trim().is_empty()) {
                Some(version) if !track.title.contains(version) => {
                    format!("{} ({version})", track.title)
                }
                _ => track.title.clone(),
            },
            seconds: track.duration_seconds.filter(|s| s.is_finite() && *s > 0.0),
        })
        .collect()
}

fn query(names: &Names) -> String {
    format!("{} {}", names.artists[0], names.albums[0])
        .chars()
        .take(100)
        .collect()
}

async fn playlists(
    store: &Store,
    names: &Names,
    songs: &[AlbumSong],
    tracks: &[Track],
) -> Result<(Vec<AlbumSource>, bool), String> {
    let found = crate::youtube_public_catalog::search(&query(names), "playlist").await?;
    let settings = store.settings()?;
    let mut reads = Vec::new();
    let mut named = found["items"]
        .as_array()
        .into_iter()
        .flatten()
        .take(MAX_VIDEOS)
        .filter_map(|item| {
            let (id, title) = (item["id"].as_str()?, item["title"].as_str()?);
            let caption = format!("{title} {}", item["subtitle"].as_str().unwrap_or_default());
            let artist = names.artists.iter().any(|name| mentions(&caption, name));
            let album = names.albums.iter().any(|name| mentions(title, name));
            ((artist || album || names.albums.iter().any(|name| mentions(&caption, name)))
                && !names_other_version(title, "", &names.albums[0]))
            .then_some((!album, !artist, id))
        })
        .collect::<Vec<_>>();
    // Spend the same three reads on album titles before artist-only hits.
    named.sort_by_key(|(missing_album, missing_artist, _)| (*missing_album, *missing_artist));
    for (_, _, id) in named.into_iter().take(MAX_PLAYLISTS) {
        let read = read_playlist(id, &settings).await.map(|(text, videos)| {
            playlist_source(id, &text, &videos, names, songs, tracks, &settings)
        });
        let whole = matches!(&read, Ok(Some((_, source))) if source.songs.iter().filter(|song| song.sure).count() == songs.len());
        reads.push(read);
        if whole {
            break;
        }
    }
    Ok(playlist_results(reads))
}

fn playlist_results(
    reads: Vec<Result<Option<(f64, AlbumSource)>, String>>,
) -> (Vec<AlbumSource>, bool) {
    let complete = reads.iter().all(Result::is_ok);
    let mut sources = reads.into_iter().flatten().flatten().collect::<Vec<_>>();
    sources.sort_by(|left, right| right.0.total_cmp(&left.0));
    (
        sources.into_iter().map(|(_, source)| source).collect(),
        complete,
    )
}

/// The first [`MAX_VIDEOS`] entries of a playlist.
async fn read_playlist(
    id: &str,
    settings: &crate::models::Settings,
) -> Result<(PlaylistText, Vec<Track>), String> {
    read_pages(|cursor| async move {
        crate::youtube_channel::browse_public_youtube_playlist(id, cursor.as_deref(), settings)
            .await
    })
    .await
}

async fn read_pages<F, Fut>(mut page: F) -> Result<(PlaylistText, Vec<Track>), String>
where
    F: FnMut(Option<String>) -> Fut,
    Fut: std::future::Future<
        Output = Result<crate::remote_playlists::RemotePlaylistBrowsePage, String>,
    >,
{
    let mut text = PlaylistText::default();
    let mut videos = Vec::new();
    let mut cursor = None;
    for number in 0..MAX_PAGES {
        let read = page(cursor.take()).await?;
        if number == 0 {
            text.title = read.title.unwrap_or_default();
            text.owner = read.owner_name.unwrap_or_default();
        }
        videos.extend(read.tracks);
        cursor = read.next_cursor;
        if cursor.is_none() || videos.len() >= MAX_VIDEOS {
            break;
        }
    }
    videos.truncate(MAX_VIDEOS);
    Ok((text, videos))
}

fn edition_heading(text: &str, names: &Names) -> bool {
    let key = |name: &str| crate::matching::normalize(&burrata_core::text_fold::search_fold(name));
    let heading = key(text);
    names.albums.iter().any(|album| {
        let album = key(album);
        !album.is_empty()
            && (heading == album
                || names.artists.iter().any(|artist| {
                    let artist = key(artist);
                    heading == format!("{artist} {album}") || heading == format!("{album} {artist}")
                }))
    })
}

fn occurrence(track: &Track) -> Option<String> {
    let identity = burrata_core::track_fingerprint::recording_identity_fingerprint(track)?;
    Some(format!(
        "{identity}:{:?}:{:?}:{:?}",
        track.disc_number, track.track_number, track.release_date
    ))
}

fn tight_runtime(track: &Track, video: &Track) -> bool {
    track
        .duration_seconds
        .zip(video.duration_seconds)
        .is_some_and(|(a, b)| a.is_finite() && a > 30. && (a - b).abs() <= 2.)
}

/// A translated caption is never an anchor for another translated caption.
/// Require two independently titled and timed neighbors of the same run.
/// Playlist offsets survive filtering of deleted/private uploads. A gap
/// cannot be closed by the order in a queue or by the filtered vector.
fn anchored_slot(
    pair: &burrata_core::album_alignment::SongVideo,
    run: &[burrata_core::album_alignment::SongVideo],
    tracks: &[Track],
    videos: &[Track],
) -> bool {
    let position = |row: &Track| {
        (row.provenance["positionScope"] == "playlist")
            .then(|| row.provenance["position"].as_i64())
            .flatten()
            .filter(|p| (1..=10_000).contains(p))
    };
    let row = &videos[pair.video];
    let Some(at) = position(row) else {
        return false;
    };
    let intervals = if pair.song == 0 {
        [1, 2]
    } else if pair.song + 1 == tracks.len() {
        [-2, -1]
    } else {
        [-1, 1]
    };
    let title = burrata_core::recording_identity::title_search_fold;
    let anchor = |offset: i64, direction: i64| {
        let other = run.iter().find(|other| {
            other.sure
                && other.run_index == pair.run_index
                && other.song as i64 == pair.song as i64 + offset
                && other.video as i64 == pair.video as i64 + direction * offset
        })?;
        let song = tracks.get(other.song)?;
        let video = videos.get(other.video)?;
        let name = title(&song.title);
        let caption = title(&video.title);
        // Public playlist rows label an unrelated uploader explicitly.
        // Otherwise a supplied artist is a performer credit (e.g. Topic).
        let artist = burrata_core::recording_identity::artist_search_fold;
        let credit = artist(&video.artist);
        let compatible = video.provenance["artistSource"] == "uploader"
            || credit.is_empty()
            || credit == artist(&song.artist);
        (compatible
            && position(video)? == at + direction * offset
            && video.provider_id != row.provider_id
            && crate::playback_sources::valid_youtube_video_id(&video.provider_id)
            && song.disc_number == tracks[pair.song].disc_number
            && tight_runtime(song, video)
            && name.chars().count() >= 5
            && tracks.iter().filter(|s| title(&s.title) == name).count() == 1
            && (caption == name || caption == title(&format!("{} - {}", song.artist, song.title))))
        .then_some(&video.provider_id)
    };
    [-1, 1].into_iter().any(|direction| {
        anchor(intervals[0], direction)
            .zip(anchor(intervals[1], direction))
            .is_some_and(|(a, b)| a != b)
    })
}

fn playlist_alignment(
    text: &PlaylistText,
    videos: &[Track],
    names: &Names,
    songs: &[AlbumSong],
    settings: &crate::models::Settings,
) -> (
    Vec<ListedVideo>,
    Vec<burrata_core::album_alignment::SongVideo>,
) {
    let listed: Vec<ListedVideo> = videos
        .iter()
        .map(|video| ListedVideo {
            title: video.title.clone(),
            channel: video.provenance["channelName"]
                .as_str()
                .unwrap_or(&video.artist)
                .to_owned(),
            seconds: video.duration_seconds,
        })
        .collect();
    let found = songs_in_playlist(
        songs,
        &listed,
        text,
        &refs(&names.artists),
        &refs(&names.albums),
        settings.album_playlist_lengths,
    );
    (listed, found)
}

fn playlist_source(
    id: &str,
    text: &PlaylistText,
    videos: &[Track],
    names: &Names,
    songs: &[AlbumSong],
    tracks: &[Track],
    settings: &crate::models::Settings,
) -> Option<(f64, AlbumSource)> {
    if tracks.len() != songs.len() {
        return None;
    }
    let (listed, found) = playlist_alignment(text, videos, names, songs, settings);
    let bits = found.iter().map(|pair| pair.bits).fold(0.0, f64::max);
    let songs = found
        .iter()
        .filter_map(|pair| {
            let video = &videos[pair.video];
            let track = &tracks[pair.song];
            let (sure, aligned_occurrence) =
                match crate::playback_sources::dated_album_caption(track, &video.title) {
                    Some(false) => return None,
                    Some(true) => {
                        if !tight_runtime(track, video) {
                            return None;
                        }
                        let aligned = edition_heading(&text.title, names)
                            && anchored_slot(pair, &found, tracks, videos);
                        let key = aligned.then(|| occurrence(track)).flatten();
                        (key.is_some(), key)
                    }
                    None => {
                        // Explicit artist-first titles on a different song cannot
                        // ride on the rest of an otherwise excellent alignment.
                        let contradicted = [" - ", " – ", " — "]
                            .into_iter()
                            .filter_map(|separator| video.title.split_once(separator))
                            .any(|(artist, title)| {
                                let fold = burrata_core::recording_identity::artist_search_fold;
                                fold(artist) == fold(&track.artist)
                                    && !same_song(title, &track.title)
                            });
                        (pair.sure && !contradicted, None)
                    }
                };
            Some(SongSource {
                song: pair.song,
                sure,
                aligned_occurrence,
                video_id: videos[pair.video].provider_id.clone(),
                video_title: listed[pair.video].title.clone(),
                video_owner: Some(listed[pair.video].channel.clone()),
                video_seconds: listed[pair.video].seconds,
                section: None,
            })
        })
        .filter(|song| crate::playback_sources::valid_youtube_video_id(&song.video_id))
        .collect::<Vec<_>>();
    (!songs.is_empty()).then(|| {
        let source = AlbumSource {
            kind: "playlist".into(),
            id: id.to_owned(),
            title: text.title.clone(),
            owner: Some(text.owner.clone()).filter(|owner| !owner.is_empty()),
            songs,
        };
        (bits, source)
    })
}

/// A video of the whole album that states when its songs start.
async fn video(
    store: &Store,
    names: &Names,
    songs: &[AlbumSong],
) -> Result<Option<AlbumSource>, String> {
    let (_keep, cancel) = tokio::sync::watch::channel(false);
    let found = crate::youtube_web_search::search_candidates(
        &format!("{} full album", query(names)),
        cancel,
        PlaybackDeadline::after(Duration::from_secs(15)),
    )
    .await
    .map_err(str::to_owned)?;
    let (artists, albums) = (refs(&names.artists), refs(&names.albums));
    let fitting = found.into_iter().filter(|video| {
        let channel = video.uploader.as_deref().unwrap_or_default();
        video
            .duration_seconds
            .is_some_and(|seconds| length_fits(songs, f64::from(seconds)))
            && names_album(&video.title, channel, &artists, &albums)
    });
    for video in fitting.take(MAX_ALBUM_VIDEOS) {
        let url = format!("https://www.youtube.com/watch?v={}", video.video_id);
        if let Ok(candidate) = crate::source_inspection::inspect_source(store, &url).await {
            if let Some(source) = video_source(&video.video_id, &candidate, songs) {
                return Ok(Some(source));
            }
        }
    }
    Ok(None)
}

fn video_source(id: &str, video: &Candidate, songs: &[AlbumSong]) -> Option<AlbumSource> {
    let marks: Vec<TimeMark> = video
        .chapters
        .iter()
        .flatten()
        .map(|chapter| TimeMark {
            seconds: chapter.start_seconds,
            title: chapter.title.clone(),
        })
        .collect();
    let description = video
        .source_metadata
        .as_ref()
        .and_then(|source| source["description"].as_str())
        .unwrap_or_default();
    let starts = album_starts(songs, video.duration_seconds?, &marks, description)?;
    Some(AlbumSource {
        kind: "video".into(),
        id: id.to_owned(),
        title: video.title.clone(),
        owner: video.uploader.clone(),
        songs: starts
            .into_iter()
            .enumerate()
            .map(|(song, section)| SongSource {
                song,
                sure: true,
                aligned_occurrence: None,
                video_id: id.to_owned(),
                video_title: video.title.clone(),
                video_owner: video.uploader.clone(),
                video_seconds: video.duration_seconds,
                section: Some(section),
            })
            .collect(),
    })
}

/// Makes `video_id`, in the playlist `test-list`, the remembered source of `track`.
#[cfg(any(test, feature = "test-support"))]
pub fn remember_for_test(store: &Store, track: &Track, video_id: &str) -> Candidate {
    let source = AlbumSource {
        kind: "playlist".into(),
        id: "test-list".into(),
        title: "Whole album".into(),
        owner: None,
        songs: vec![SongSource {
            song: 0,
            sure: true,
            aligned_occurrence: None,
            video_id: video_id.into(),
            video_title: "A video".into(),
            video_owner: None,
            video_seconds: track.duration_seconds,
            section: None,
        }],
    };
    let album = Album {
        songs: vec![(
            track.id.clone(),
            track.title.clone(),
            track.duration_seconds,
        )],
        sources: vec![source],
        ..Album::default()
    };
    let key = found_key(store, track).unwrap();
    store
        .set_provider_cache(CACHE, &key, &json!(album), 600)
        .unwrap();
    note_checked(store, track);
    remembered(store, track).unwrap()
}

#[cfg(test)]
#[path = "album_fallback_tests.rs"]
pub(crate) mod tests;
