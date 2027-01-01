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
    // Persist only opaque song fingerprints and approved public video IDs.
    // A missing provider cache must never erase the scope of a refusal.
    approved: Vec<(String, String)>,
}

impl Binding {
    pub(super) fn valid(&self, key: &str) -> bool {
        let hex = |s: &str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
        key.strip_prefix(PREFIX).is_some_and(hex)
            && hex(&self.digest)
            && valid_id(&self.id)
            && (1..=MAX_TRACKS).contains(&self.total)
            && (1..=self.total).contains(&self.eligible_count)
            && self.approved.len() == self.eligible_count
            && self
                .approved
                .iter()
                .all(|(slot, id)| hex(slot) && crate::playback_sources::valid_youtube_video_id(id))
    }

    fn includes(&self, wanted: &str, candidate: &str) -> bool {
        self.approved.iter().any(|(slot, id)| {
            slot == wanted && candidate.strip_prefix("youtube:") == Some(id.as_str())
        })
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

pub const SPOTIFY_EDITION: &str =
    "Reopen the complete Spotify album and check that its tracks belong to this edition.";

// A track ID may have been cached by a different album, playlist or artist
// page. Only an exact local album occurrence is a usable offline seed.
fn spotify_position(row: &Track, album: &str) -> Option<usize> {
    use burrata_core::spotify_catalog_identity::valid_spotify_id;
    let p = &row.provenance;
    let position = usize::try_from(p["position"].as_u64()?).ok()?;
    if row.provider != "spotify"
        || !valid_spotify_id(album)
        || !valid_spotify_id(&row.provider_id)
        || row.id != format!("spotify:{}", row.provider_id)
        || row.source_url != format!("https://open.spotify.com/track/{}", row.provider_id)
        || p["albumId"] != album
        || p["positionScope"] != "album"
        || p["remotePlaylist"] != true
        || !(1..=MAX_TRACKS).contains(&position)
        || p["remoteEntryId"] != format!("album_{album}_{}", position - 1)
        || p.get("albumUri")
            .is_some_and(|uri| uri != &format!("spotify:album:{album}"))
        || p["manualFields"]
            .as_object()
            .is_some_and(|fields| fields.values().any(|v| v == true))
        || row.title.trim().is_empty()
        || row.artist.trim().is_empty()
        || !row
            .duration_seconds
            .is_some_and(|n| n.is_finite() && n > 0.)
    {
        return None;
    }
    Some(position - 1)
}

pub fn matches_spotify_album(row: &Track, album: &str) -> bool {
    spotify_position(row, album).is_some() && slot(row).is_some()
}

// Keep the recording fingerprint used by refusals. Bind the stronger source
// occurrence to the ordered slots in the approved cache digest.
fn spotify_slot(row: &Track, album: &str, index: usize) -> Option<String> {
    if spotify_position(row, album)? != index {
        return None;
    }
    let p = &row.provenance;
    Some(hash(&(
        slot(row)?,
        index,
        &row.title,
        &row.artist,
        &row.album,
        &p["artistCredits"],
        &p["recordingContext"],
        &p["libraryAlbumSnapshot"],
        row.disc_total,
        row.track_total,
    )))
}

fn spotify_facts(
    store: &Store,
    track: &Track,
    album: &str,
    page: crate::remote_playlists::RemoteAlbumTracksPage,
) -> Result<AlbumFacts, String> {
    let total = page.tracks.len();
    let index = spotify_position(track, album).ok_or(SPOTIFY_EDITION)?;
    if page.provider != "spotify"
        || page.album.id != album
        || page.next_cursor.is_some()
        || !(1..=MAX_TRACKS).contains(&total)
        || page.total != Some(total)
        || page.album.total_tracks != Some(total)
        || page.album.artists.is_empty()
        || page.tracks.get(index).map(|row| &row.id) != Some(&track.id)
    {
        return Err(SPOTIFY_EDITION.into());
    }
    let ids: Vec<_> = page.tracks.iter().map(|row| row.id.clone()).collect();
    let songs = store.get_tracks(&ids)?;
    if songs.len() != total || ids.iter().collect::<HashSet<_>>().len() != total {
        return Err(SPOTIFY_EDITION.into());
    }
    for (i, (remote, local)) in page.tracks.iter().zip(&songs).enumerate() {
        let exact = spotify_slot(remote, album, i).ok_or(SPOTIFY_EDITION)?;
        if remote.album.as_ref() != Some(&page.album.title)
            || spotify_slot(local, album, i).as_ref() != Some(&exact)
            || (i == index && spotify_slot(track, album, i).as_ref() != Some(&exact))
        {
            return Err(SPOTIFY_EDITION.into());
        }
    }
    Ok(AlbumFacts {
        title: page.album.title,
        artists: page.album.artists,
        songs,
    })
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
            approved: self
                .source
                .songs
                .iter()
                .filter_map(|s| Some((s.aligned_occurrence.clone()?, s.video_id.clone())))
                .collect(),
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
    spotify_album: Option<String>,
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
        spotify_album: None,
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

impl Proposal {
    fn bind_spotify(&mut self, album: &str, facts: &AlbumFacts) -> Result<(), String> {
        for (i, (_, proof)) in self.mapping.slots.iter_mut().enumerate() {
            *proof = spotify_slot(&facts.songs[i], album, i).ok_or(SPOTIFY_EDITION)?;
        }
        self.spotify_album = Some(album.to_owned());
        Ok(())
    }
}

async fn load(
    store: &Store,
    lookup: &dyn AlbumLookup,
    track: &Track,
    id: &str,
    spotify_album: Option<&str>,
) -> Result<Proposal, String> {
    let load = async {
        let facts = if let Some(album) = spotify_album {
            if !matches_spotify_album(track, album) {
                return Err(SPOTIFY_EDITION.into());
            }
            let service = lookup.spotify().ok_or(SPOTIFY_EDITION)?;
            let page = crate::storage::with_read_only_catalog_request(
                service.spotify_link_album(album, MAX_TRACKS),
            )
            .await
            .map_err(|_| SPOTIFY_EDITION)?;
            spotify_facts(store, track, album, page)?
        } else if let Some(local) = local_album(store, track) {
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
        let mut proposal = propose(store, track, id, &facts, text, &videos)?;
        if let Some(album) = spotify_album {
            proposal.bind_spotify(album, &facts)?;
        }
        Ok(proposal)
    };
    tokio::time::timeout(BUDGET, load)
        .await
        .map_err(|_| NETWORK)?
}

// Opaque tokens cannot be replayed by another host or for another track.
// Only the mapping lives here, never the submitted address or credentials.
struct Review {
    spotify_album: Option<String>,
    epoch: u64,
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

#[cfg(test)]
fn review(store: &Arc<Store>, track: &Track, proposal: Proposal) -> Result<Value, String> {
    review_at(store, track, proposal, store.sync_restore_epoch())
}

fn review_at(
    store: &Arc<Store>,
    track: &Track,
    proposal: Proposal,
    epoch: u64,
) -> Result<Value, String> {
    let Proposal {
        spotify_album,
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
            spotify_album,
            epoch,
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
    preview_for(store, lookup, track, url, None).await
}

pub async fn preview_for(
    store: &Arc<Store>,
    lookup: &dyn AlbumLookup,
    track: &Track,
    url: &str,
    spotify_album: Option<&str>,
) -> Result<Value, String> {
    let epoch = store.sync_restore_epoch();
    let id = playlist_id(url)?;
    slot(track).ok_or(EDITION)?;
    let proposal = load(store, lookup, track, &id, spotify_album).await?;
    if store.sync_restore_epoch() != epoch {
        return Err(STALE.into());
    }
    review_at(store, track, proposal, epoch)
}

pub fn confirm(store: &Arc<Store>, track: &Track, id: &str, token: &str) -> Result<Value, String> {
    confirm_for(store, track, id, token, None)
}

pub fn confirm_for(
    store: &Arc<Store>,
    track: &Track,
    id: &str,
    token: &str,
    spotify_album: Option<&str>,
) -> Result<Value, String> {
    let key = edition(track).ok_or(STALE)?;
    let seed = slot(track).ok_or(STALE)?;
    let review = {
        let mut reviews = pending();
        let pos = reviews
            .iter()
            .position(|r| {
                r.token == token
                    && r.spotify_album.as_deref() == spotify_album
                    && r.host.ptr_eq(&Arc::downgrade(store))
                    && r.mapping.source.id == id
                    && r.seed == seed
            })
            .ok_or(STALE)?;
        reviews.remove(pos)
    };
    let _guard = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let _write = store.try_library_write()?;
    let mut choice = decision_for_key(store, &key);
    if store.sync_restore_epoch() != review.epoch
        || choice.link != review.previous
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
    if spotify_album.is_some() && current_rows.len() != ids.len() {
        return Err(STALE.into());
    }
    for (index, (id, expected)) in mapping.slots.iter().enumerate() {
        // A preview does not import the release. Rows absent locally can
        // only play if their exact catalog occurrence is requested later.
        if let Some(row) = current_rows.iter().find(|row| &row.id == id) {
            let proof = match spotify_album {
                Some(album) => spotify_slot(row, album, index),
                None => slot(row),
            };
            if proof.as_ref() != Some(expected)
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
                && mapping.slots.get(s.song).is_some_and(|(id, proof)| {
                    id == &track.id
                        && (proof == &wanted
                            || track.provenance["albumId"]
                                .as_str()
                                .and_then(|album| spotify_slot(track, album, s.song))
                                .as_ref()
                                == Some(proof))
                })
        })?
        .clone();
    if rejected(store, track, &song.video_id) {
        return None;
    }
    Some((mapping.source, song))
}

// A cache cleanup or restored backup may lose provider metadata. Re-read
// once per edition in the background, accepting only the reviewed bytes.
pub(crate) fn refresh_missing(store: &Arc<Store>, lookup: &Arc<dyn AlbumLookup>, track: &Track) {
    let epoch = store.sync_restore_epoch();
    let Some(binding) = current(store, track) else {
        return;
    };
    let Some(key) = edition(track) else { return };
    let Some(wanted) = slot(track) else { return };
    if !binding.approved.iter().any(|(s, _)| s == &wanted) {
        return;
    }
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
        if store.sync_restore_epoch() != epoch || current(&store, &track).as_ref() != Some(&binding)
        {
            return;
        }
        // A queued row can outlive an edit or a replaced catalog listing.
        // Only a current, approved occurrence may trigger a Spotify refresh.
        let album = if track.provider == "spotify" && track.provenance["remotePlaylist"] == true {
            let Some(id) = track.provenance["albumId"].as_str() else {
                return;
            };
            let Some(index) = spotify_position(&track, id) else {
                return;
            };
            let Ok(Some(local)) = store.get_track(&track.id) else {
                return;
            };
            if spotify_slot(&local, id, index) != spotify_slot(&track, id, index) {
                return;
            }
            Some(id)
        } else {
            None
        };
        let result = load(&store, lookup.as_ref(), &track, &binding.id, album).await;
        let Ok(_write) = store.try_library_write() else {
            return;
        };
        if store.sync_restore_epoch() != epoch {
            return;
        }
        if let Ok(proposal) = result {
            if restore(&store, &track, &binding, &proposal.mapping) {
                return;
            }
        }
        let _ = store.set_provider_cache(CACHE, &format!("pause:{cache}"), &json!(true), PAUSE_TTL);
    });
}

fn restore(store: &Store, track: &Track, binding: &Binding, mapping: &Mapping) -> bool {
    let Some(key) = edition(track) else {
        return false;
    };
    mapping.binding(&key) == *binding
        && current(store, track).as_ref() == Some(binding)
        && mapping.save(store, binding).is_ok()
}

// Remember the exact host-approved mapping used for successful extraction.
// Neither a client-supplied album mark nor the playlist's current contents
// can tell us which edition and uploads the listener heard before unlink.
struct Played {
    host: Weak<Store>,
    created: Instant,
    occurrence: String,
    candidate: String,
    binding: Binding,
}
static PLAYED: Mutex<Vec<Played>> = Mutex::new(Vec::new());

fn recent() -> std::sync::MutexGuard<'static, Vec<Played>> {
    let mut entries = PLAYED.lock().unwrap_or_else(|e| e.into_inner());
    entries.retain(|r| {
        r.host.strong_count() > 0 && r.created.elapsed() < Duration::from_secs(12 * 60 * 60)
    });
    entries
}

pub(crate) fn note_played(store: &Arc<Store>, track: &Track, chosen: &Candidate) {
    let Some(source) = album_source(chosen).filter(|m| m["linked"] == true) else {
        return;
    };
    let (Some(binding), Some(occurrence)) = (current(store, track), slot(track)) else {
        return;
    };
    if source["id"] != binding.id || !binding.includes(&occurrence, &chosen.id) {
        return;
    }
    let host = Arc::downgrade(store);
    let mut entries = recent();
    entries.retain(|r| {
        !r.host.ptr_eq(&host) || r.occurrence != occurrence || r.candidate != chosen.id
    });
    if entries.len() >= 64 {
        entries.remove(0);
    }
    entries.push(Played {
        host,
        occurrence,
        created: Instant::now(),
        candidate: chosen.id.clone(),
        binding,
    });
}

pub(crate) fn refuse_played(
    store: &Store,
    track: &Track,
    candidate: &str,
) -> Result<Option<String>, String> {
    let (Some(key), Some(wanted)) = (edition(track), slot(track)) else {
        return Ok(None);
    };
    let _guard = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let choice = decision_for_key(store, &key);
    let mut entries = recent();
    let pos = entries.iter().position(|r| {
        std::ptr::eq(r.host.as_ptr(), store) && r.occurrence == wanted && r.candidate == candidate
    });
    // Restart drops extraction receipts. The durable approved row still
    // identifies a linked video even when its metadata has expired.
    let Some(binding) = pos.map(|i| entries[i].binding.clone()).or_else(|| {
        choice
            .link
            .clone()
            .filter(|b| b.valid(&key) && b.includes(&wanted, candidate))
    }) else {
        return Ok(None);
    };
    let id = binding.id.clone();
    if let Some(index) = pos {
        entries.remove(index);
    }
    drop(entries);
    veto(store, key, choice, binding)?;
    Ok(Some(id))
}

// Caller holds WRITING. Leave a different replacement link intact. When
// re-reviewing the same list, remember both sets of approved video IDs.
fn veto(store: &Store, key: String, mut choice: Decided, binding: Binding) -> Result<(), String> {
    let id = binding.id;
    let replacement = choice.link.take_if(|b| b.id == id);
    let rows = choice.recordings.entry(id.clone()).or_default();
    for (slot, video) in binding
        .approved
        .into_iter()
        .chain(replacement.into_iter().flat_map(|b| b.approved))
    {
        if !rows.iter().any(|r| r.song.0 == slot && r.video == video) {
            rows.push(RefusedRecording {
                song: (slot, String::new(), None),
                video,
            });
        }
    }
    if !choice.refused.contains(&id) {
        choice.refused.push(id);
    }
    save_decision(store, key.clone(), choice)?;
    invalidate(store, &key);
    Ok(())
}

pub(super) fn reserved(store: &Store, track: &Track) -> Option<String> {
    current(store, track).map(|b| b.id)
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
    let binding = choice.link.take().ok_or(STALE)?;
    veto(store, key, choice, binding)?;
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
