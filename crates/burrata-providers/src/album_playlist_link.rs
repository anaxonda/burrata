//! An owner's explicit playlist fallback. A preview is never authority to
//! play. Only a confirmed digest of a specific edition's mapping is.
use super::*;
use burrata_core::recording_identity::{artist_search_fold, title_search_fold, RecordingIdentity};
use sha2::{Digest, Sha256};
use std::{sync::Weak, time::Instant};

pub(super) const KIND: &str = "linkedPlaylist";
const PREFIX: &str = "album:edition:";
const MAX_TRACKS: usize = 120;
const STALE: &str = "This review expired or the album changed. Preview the playlist again.";
const EDITION: &str = "Open a complete catalog edition of this album to link a playlist.";
const URL_ERROR: &str = "Enter a public YouTube playlist address or playlist ID.";
const NETWORK: &str = "Could not read this public playlist. Check its address and visibility.";

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Binding {
    id: String,
    digest: String,
    eligible_count: usize,
    total: usize,
}

impl Binding {
    pub(super) fn valid(&self, key: &str) -> bool {
        let hex = |s: &str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
        key.strip_prefix(PREFIX).is_some_and(hex)
            && hex(&self.digest)
            && valid_id(&self.id)
            && (1..=MAX_TRACKS).contains(&self.total)
            && (1..=self.total).contains(&self.eligible_count)
    }

    fn summary(&self) -> Value {
        json!({"id":self.id,"eligibleCount":self.eligible_count,"total":self.total})
    }
}

fn valid_id(id: &str) -> bool {
    (10..=80).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        && crate::youtube_channel::is_youtube_playlist_link(&format!(
            "https://www.youtube.com/playlist?list={id}"
        ))
}

fn playlist_id(input: &str) -> Result<String, String> {
    if input.len() > 2048 || input.chars().any(char::is_control) {
        return Err(URL_ERROR.into());
    }
    if valid_id(input) {
        return Ok(input.to_owned());
    }
    let url = url::Url::parse(input).map_err(|_| URL_ERROR)?;
    if !crate::youtube_channel::is_youtube_playlist_link(input)
        || url.query_pairs().filter(|(name, _)| name == "list").count() != 1
    {
        return Err(URL_ERROR.into());
    }
    crate::remote_playlists::normalize_playlist_reference("youtube", input)
        .ok()
        .filter(|id| valid_id(id))
        .ok_or_else(|| URL_ERROR.into())
}

fn hash(value: &impl Serialize) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(value).expect("serializable album metadata"))
    )
}

// Album names, artist names and release groups are not edition identifiers.
pub(super) fn edition(track: &Track) -> Option<String> {
    let p = &track.provenance;
    let provider = match track.provider.as_str() {
        "catalog" => p["catalogProvider"].as_str()?,
        "youtube" => "youtube-music",
        "spotify" | "deezer" | "itunes" | "apple_music" => track.provider.as_str(),
        _ => return None,
    };
    let values = [
        &p["releaseId"],
        &p["albumBrowseId"],
        &p["albumId"],
        &p["catalog"]["albumId"],
        &p["recordingContext"]["albumId"],
        &p["remoteCatalog"]["albumId"],
    ];
    if track.provider == "catalog" && p["releaseId"].is_null()
        || track.provider == "youtube" && p["albumBrowseId"].is_null()
    {
        return None;
    }
    let mut ids = values.iter().filter(|v| !v.is_null()).map(|v| match v {
        Value::String(id) => Some(id.clone()),
        Value::Number(n) => n.as_u64().map(|n| n.to_string()),
        _ => None,
    });
    let id = ids.next()??;
    if provider == "spotify"
        && p["recordingContext"]["albumUri"]
            .as_str()
            .is_some_and(|uri| uri != format!("spotify:album:{id}"))
    {
        return None;
    }
    let title = track.album.as_ref()?.trim();
    if provider.is_empty()
        || id.trim().is_empty()
        || id.len() > 256
        || title.is_empty()
        || ids.any(|other| other.as_ref() != Some(&id))
    {
        return None;
    }
    Some(format!("{PREFIX}{}", hash(&(provider, id, title))))
}

fn slot(track: &Track) -> Option<String> {
    let p = &track.provenance;
    if track.id.is_empty()
        || track.provider_id.is_empty()
        || RecordingIdentity::from_track(track).identifier_conflict
    {
        return None;
    }
    Some(hash(&(
        edition(track)?,
        &track.id,
        &track.provider_id,
        occurrence(track)?,
        &track.recording_date,
        &p["recordingId"],
        &p["trackGuid"],
        &p["trackPosition"],
        &p["occurrence"],
    )))
}

fn current(store: &Store, track: &Track) -> Option<Binding> {
    let key = edition(track)?;
    let choice = decision_for_key(store, &key);
    choice
        .link
        .filter(|link| link.valid(&key) && !choice.refused.contains(&link.id))
}

pub fn status(store: &Store, track: &Track) -> Value {
    current(store, track).map_or(Value::Null, |link| link.summary())
}

#[derive(Serialize, Deserialize)]
struct Mapping {
    source: AlbumSource,
    // All tracks, including unmatched rows, pin the order of the edition.
    slots: Vec<(String, String)>,
    positions: Vec<u64>,
}
impl Mapping {
    fn binding(&self, key: &str) -> Binding {
        Binding {
            id: self.source.id.clone(),
            digest: hash(&(key, self)),
            eligible_count: self.source.songs.len(),
            total: self.slots.len(),
        }
    }
    fn save(&self, store: &Store, binding: &Binding) -> Result<(), String> {
        store.set_provider_cache(CACHE, &cache_key(binding), &json!(self), FOUND_TTL)
    }
}

fn cache_key(link: &Binding) -> String {
    format!("approved:{}", link.digest)
}

fn cached(store: &Store, key: &str, binding: &Binding) -> Option<Mapping> {
    let mapping: Mapping = read(store, &cache_key(binding))?;
    (mapping.binding(key) == *binding
        && mapping.source.kind == KIND
        && mapping.source.songs.iter().all(|s| {
            crate::playback_sources::valid_youtube_video_id(&s.video_id) && s.section.is_none()
        }))
    .then_some(mapping)
}

fn rejected(store: &Store, track: &Track, video: &str) -> bool {
    let id = format!("youtube:{video}");
    refused_videos(store, track).contains(&id)
        || !store.ai_match_record(&track.id).is_ok_and(|record| {
            !record["rejectedByUser"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|v| v == &id)
        })
}

fn eligible_caption(track: &Track, video: &Track) -> bool {
    let artist = artist_search_fold(&video.artist);
    if video.provenance["artistSource"] != "uploader"
        && !artist.is_empty()
        && artist != artist_search_fold(&track.artist)
    {
        return false;
    }
    crate::playback_sources::dated_album_caption(track, &video.title).unwrap_or_else(|| {
        let title = title_search_fold(&video.title);
        !title.is_empty()
            && (title == title_search_fold(&track.title)
                || title == title_search_fold(&format!("{} - {}", track.artist, track.title)))
    })
}

struct Proposal {
    mapping: Mapping,
    review: Value,
}

fn propose(
    store: &Store,
    track: &Track,
    id: &str,
    facts: &AlbumFacts,
    text: PlaylistText,
    videos: &[Track],
) -> Result<Proposal, String> {
    let key = edition(track).ok_or(EDITION)?;
    let seed = slot(track).ok_or(EDITION)?;
    let tracks = &facts.songs;
    if !(1..=MAX_TRACKS).contains(&tracks.len()) {
        return Err(EDITION.into());
    }
    let mut distinct = HashSet::new();
    let slots = tracks
        .iter()
        .map(|row| {
            let snapshot = &row.provenance["libraryAlbumSnapshot"];
            if edition(row).as_ref() != Some(&key)
                || !distinct.insert(&row.id)
                || snapshot["complete"] == false
                || snapshot["total"]
                    .as_u64()
                    .is_some_and(|n| n != tracks.len() as u64)
            {
                return Err(EDITION);
            }
            Ok((row.id.clone(), slot(row).ok_or(EDITION)?))
        })
        .collect::<Result<Vec<_>, &str>>()?;
    if !slots.iter().any(|(_, s)| s == &seed) {
        return Err(EDITION.into());
    }
    let names = known_names(store, facts, track);
    if names.artists.is_empty() || !edition_heading(&text.title, &names) {
        return Err("The playlist title does not identify this album edition.".into());
    }
    if decided(store, track).refused.iter().any(|s| s == id) {
        return Err("You previously refused this playlist for this album.".into());
    }
    let (listed, pairs) =
        playlist_alignment(&text, videos, &names, &songs_of(tracks), &store.settings()?);
    let mut songs = Vec::new();
    let mut positions = Vec::new();
    let mut rows = Vec::new();
    for (i, song) in tracks.iter().enumerate() {
        let pair = pairs.iter().find(|p| p.song == i);
        let video = pair.map(|p| &videos[p.video]);
        let position = video.and_then(|v| v.provenance["position"].as_u64());
        let reason = match (pair, video, position) {
            (Some(pair), Some(video), Some(position)) => {
                let vid = &video.provider_id;
                if !crate::playback_sources::valid_youtube_video_id(vid)
                    || videos.iter().filter(|v| &v.provider_id == vid).count() != 1
                {
                    Some("Missing or repeated video")
                } else if !tight_runtime(song, video) || !eligible_caption(song, video) {
                    Some("Title, artist or duration does not match")
                } else if !pair.sure || !anchored_slot(pair, &pairs, tracks, videos) {
                    Some("Insufficient matching neighbors in playlist order")
                } else if rejected(store, song, vid) {
                    Some("Previously refused")
                } else {
                    positions.push(position);
                    songs.push(SongSource {
                        song: i,
                        sure: true,
                        aligned_occurrence: Some(slots[i].1.clone()),
                        video_id: vid.clone(),
                        video_title: video.title.clone(),
                        video_owner: Some(listed[pair.video].channel.clone()),
                        video_seconds: video.duration_seconds,
                        section: None,
                    });
                    None
                }
            }
            _ => Some("No aligned playlist entry"),
        };
        rows.push(json!({"index":i+1,"title":song.title,"position":position,"videoTitle":video.map(|v|&v.title),"usable":reason.is_none(),"reason":reason}));
    }
    let source = AlbumSource {
        kind: KIND.into(),
        id: id.into(),
        title: text.title,
        owner: Some(text.owner).filter(|s| !s.is_empty()),
        songs,
    };
    let review = json!({"id":id,"title":source.title,"owner":source.owner,"album":facts.title,
        "artist":facts.artists.first().unwrap_or(&track.artist),"songs":rows,"eligibleCount":source.songs.len(),"total":tracks.len(),"reviewId":null});
    Ok(Proposal {
        mapping: Mapping {
            source,
            slots,
            positions,
        },
        review,
    })
}

// A complete single disc can be reconstructed without another catalog
// request. Source ordinals only. Never assume a partial list is an album.
fn local_album(store: &Store, track: &Track) -> Option<AlbumFacts> {
    let key = edition(track)?;
    let mut songs = store.cached_album_listings(track).ok()?;
    songs.retain(|row| edition(row).as_ref() == Some(&key));
    if !(1..=MAX_TRACKS).contains(&songs.len()) {
        return None;
    }
    songs.sort_by_key(|row| row.track_number);
    let total = songs.len() as u32;
    for (index, row) in songs.iter().enumerate() {
        let snapshot = &row.provenance["libraryAlbumSnapshot"];
        let known = snapshot["complete"] == true && snapshot["total"] == total;
        if (!known && row.track_total != Some(total))
            || row.disc_number.unwrap_or(1) != 1
            || row.disc_total.unwrap_or(1) != 1
            || row.track_number != Some(index as u32 + 1)
            || row.provenance["manualFields"]["trackNumber"] == true
            || snapshot["complete"] == false
            || row.track_total.is_some_and(|n| n != total)
            || row.duration_seconds.is_none()
        {
            return None;
        }
    }
    Some(AlbumFacts {
        title: track.album.clone()?,
        artists: vec![track.album_artist.as_ref().unwrap_or(&track.artist).clone()],
        songs,
    })
}

async fn load(
    store: &Store,
    lookup: &dyn AlbumLookup,
    track: &Track,
    id: &str,
) -> Result<Proposal, String> {
    let load = async {
        let facts = if let Some(local) = local_album(store, track) {
            local
        } else {
            crate::storage::with_read_only_catalog_request(lookup.album_of(track.clone()))
                .await
                .map_err(|_| EDITION)?
                .ok_or(EDITION)?
        };
        if facts.songs.len() > MAX_TRACKS || !facts.songs.iter().any(|row| slot(row) == slot(track))
        {
            return Err(EDITION.into());
        }
        let (text, videos) = read_playlist(id, &store.settings()?)
            .await
            .map_err(|_| NETWORK)?;
        propose(store, track, id, &facts, text, &videos)
    };
    tokio::time::timeout(BUDGET, load)
        .await
        .map_err(|_| NETWORK)?
}

// Opaque tokens cannot be replayed by another host or for another track.
// Only the mapping lives here, never the submitted address or credentials.
struct Review {
    token: String,
    created: Instant,
    host: Weak<Store>,
    key: String,
    seed: String,
    previous: Option<Binding>,
    mapping: Mapping,
}

static PENDING: Mutex<Vec<Review>> = Mutex::new(Vec::new());
fn pending() -> std::sync::MutexGuard<'static, Vec<Review>> {
    let mut reviews = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    reviews.retain(|r| r.created.elapsed() < Duration::from_secs(600) && r.host.strong_count() > 0);
    reviews
}

fn invalidate(store: &Store, key: &str) {
    pending().retain(|r| r.key != key || !std::ptr::eq(r.host.as_ptr(), store));
}

fn review(store: &Arc<Store>, track: &Track, proposal: Proposal) -> Result<Value, String> {
    let Proposal {
        mapping,
        mut review,
    } = proposal;
    let previous = current(store, track);
    if !mapping.source.songs.is_empty() {
        let token = uuid::Uuid::new_v4().to_string();
        review["reviewId"] = json!(token);
        let mut reviews = pending();
        if reviews.len() >= 8 {
            reviews.remove(0);
        }
        reviews.push(Review {
            token,
            host: Arc::downgrade(store),
            key: edition(track).ok_or(EDITION)?,
            created: Instant::now(),
            seed: slot(track).ok_or(EDITION)?,
            previous: previous.clone(),
            mapping,
        });
    }
    Ok(json!({"review":review,"linked":previous.map(|link|link.summary())}))
}

pub async fn preview(
    store: &Arc<Store>,
    lookup: &dyn AlbumLookup,
    track: &Track,
    url: &str,
) -> Result<Value, String> {
    let id = playlist_id(url)?;
    slot(track).ok_or(EDITION)?;
    let proposal = load(store, lookup, track, &id).await?;
    review(store, track, proposal)
}

pub fn confirm(store: &Arc<Store>, track: &Track, id: &str, token: &str) -> Result<Value, String> {
    let key = edition(track).ok_or(STALE)?;
    let seed = slot(track).ok_or(STALE)?;
    let review = {
        let mut reviews = pending();
        let pos = reviews
            .iter()
            .position(|r| {
                r.token == token
                    && r.host.ptr_eq(&Arc::downgrade(store))
                    && r.mapping.source.id == id
                    && r.seed == seed
            })
            .ok_or(STALE)?;
        reviews.remove(pos)
    };
    let _guard = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let mut choice = decision_for_key(store, &key);
    if choice.link != review.previous
        || choice
            .refused
            .iter()
            .chain(&decided(store, track).refused)
            .any(|s| s == id)
    {
        return Err(STALE.into());
    }
    let mapping = review.mapping;
    let ids = mapping
        .slots
        .iter()
        .map(|(id, _)| id.clone())
        .collect::<Vec<_>>();
    let current_rows = store.get_tracks(&ids)?;
    for (index, (id, expected)) in mapping.slots.iter().enumerate() {
        // A preview does not import the release. Rows absent locally can
        // only play if their exact catalog occurrence is requested later.
        if let Some(row) = current_rows.iter().find(|row| &row.id == id) {
            if slot(row).as_ref() != Some(expected)
                || mapping
                    .source
                    .songs
                    .iter()
                    .any(|s| s.song == index && rejected(store, row, &s.video_id))
            {
                return Err(STALE.into());
            }
        }
    }
    let binding = mapping.binding(&key);
    if !binding.valid(&key) {
        return Err(STALE.into());
    }
    mapping.save(store, &binding)?;
    let linked = binding.summary();
    choice.link = Some(binding);
    save_decision(store, key.clone(), choice)?;
    invalidate(store, &key);
    Ok(json!({"ok":true,"linked":linked}))
}

pub fn unlink(store: &Store, track: &Track, id: &str) -> Result<Value, String> {
    let _guard = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let key = edition(track).ok_or(EDITION)?;
    let mut choice = decision_for_key(store, &key);
    if choice.link.as_ref().is_none_or(|link| link.id != id) {
        return Err(STALE.into());
    }
    choice.link = None;
    save_decision(store, key.clone(), choice)?;
    invalidate(store, &key);
    Ok(json!({"ok":true,"linked":null}))
}

pub(super) fn selected(
    store: &Store,
    track: &Track,
    legacy: &Decided,
) -> Option<(AlbumSource, SongSource)> {
    let binding = current(store, track)?;
    if legacy.refused.contains(&binding.id) {
        return None;
    }
    let mapping = cached(store, &edition(track)?, &binding)?;
    let wanted = slot(track)?;
    let song = mapping
        .source
        .songs
        .iter()
        .find(|s| {
            s.aligned_occurrence.as_ref() == Some(&wanted)
                && mapping
                    .slots
                    .get(s.song)
                    .is_some_and(|(id, s)| id == &track.id && s == &wanted)
        })?
        .clone();
    if rejected(store, track, &song.video_id) {
        return None;
    }
    Some((mapping.source, song))
}

// A cache cleanup or restored backup may lose provider metadata. Re-read
// once per edition in the background, accepting only the reviewed bytes.
pub(super) fn refresh_missing(store: &Arc<Store>, lookup: &Arc<dyn AlbumLookup>, track: &Track) {
    let Some(binding) = current(store, track) else {
        return;
    };
    let Some(key) = edition(track) else { return };
    let cache = cache_key(&binding);
    if cached(store, &key, &binding).is_some() || paused(store, &cache) {
        return;
    }
    let Ok(turn) = album_turn(&cache).try_lock_owned() else {
        return;
    };
    let (store, track, lookup) = (store.clone(), track.clone(), lookup.clone());
    burrata_core::rt::spawn(async move {
        let _turn = turn;
        if let Ok(proposal) = load(&store, lookup.as_ref(), &track, &binding.id).await {
            if proposal.mapping.binding(&key) == binding
                && current(&store, &track).as_ref() == Some(&binding)
                && proposal.mapping.save(&store, &binding).is_ok()
            {
                return;
            }
        }
        let _ = store.set_provider_cache(CACHE, &format!("pause:{cache}"), &json!(true), PAUSE_TTL);
    });
}

pub(super) fn change_refusal(
    store: &Store,
    track: &Track,
    id: &str,
    decision: &str,
) -> Result<bool, String> {
    let Some(key) = edition(track) else {
        return Ok(false);
    };
    let mut choice = decision_for_key(store, &key);
    if decision == "choose" && choice.refused.iter().any(|s| s == id) {
        return Err("Clear this edition’s refusal before choosing this playlist.".into());
    }
    if decision == "clear" && choice.refused.iter().any(|s| s == id) {
        choice.refused.retain(|s| s != id);
        save_decision(store, key, choice)?;
        return Ok(true);
    }
    if decision != "refuse" || choice.link.as_ref().is_none_or(|b| b.id != id) {
        return Ok(false);
    }
    if let Some(mapping) = choice.link.take().and_then(|b| cached(store, &key, &b)) {
        let rows = mapping
            .source
            .songs
            .into_iter()
            .filter_map(|s| {
                Some(RefusedRecording {
                    song: (s.aligned_occurrence?, String::new(), None),
                    video: s.video_id,
                })
            })
            .collect();
        choice.recordings.insert(id.to_owned(), rows);
    }
    choice.refused.push(id.to_owned());
    save_decision(store, key.clone(), choice)?;
    invalidate(store, &key);
    Ok(true)
}

pub(super) fn refused(store: &Store, track: &Track) -> HashSet<String> {
    let mut set = HashSet::new();
    if let Some(key) = edition(track) {
        let choice = decision_for_key(store, &key);
        if !choice.refused.is_empty() {
            if let Some(wanted) = slot(track) {
                for row in choice
                    .recordings
                    .values()
                    .flatten()
                    .filter(|r| r.song.0 == wanted)
                {
                    set.insert(format!("youtube:{}", row.video));
                }
            }
        }
    }
    set
}

pub(crate) fn still_selected(store: &Store, track: &Track, chosen: &Candidate) -> bool {
    chosen_source(store, track).is_some_and(|(source, song)| {
        source.kind == KIND
            && album_source(chosen).is_some_and(|m| m["id"] == source.id)
            && chosen.id == format!("youtube:{}", song.video_id)
            && chosen.title == song.video_title
    })
}

#[cfg(test)]
#[path = "album_playlist_link_tests.rs"]
mod fixtures;
