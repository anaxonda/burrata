//! Lidarr's copy of MusicBrainz as what album and artist pages show first. The
//! official server fills in what the copy lacks. Matching and identity reads do
//! not come here.
use super::*;
use std::{future::Future, pin::Pin, time::Instant};

const TRACKS: &str = "artists.release-tracks.lidarr.v1";
const ARTIST: &str = "artists.profile.lidarr.v1";
const ALBUMS: &str = "artists.discography.lidarr.v1";
const OFFICIAL_TRACKS: &str = "artists.release-tracks.musicbrainz";
const OFFICIAL_ALBUMS: &str = "artists.discography.musicbrainz.v2";
const COPY_TTL: u64 = 10 * 60;
const HEDGE: Duration = Duration::from_millis(700);
const ALBUMS_HEDGE: Duration = Duration::from_millis(1500);
const REFUSAL_MEMORY: Duration = Duration::from_secs(30);
const MAX_ALBUMS: usize = 500;
/// Rows, whether more follow, raw row count, and whether rows were dropped.
type AlbumIndex = (Vec<ArtistReleaseRef>, bool, u32, bool);
pub(super) const BUSY: &str = "MusicBrainz is busy. Try again in a moment.";

/// Guests and previews make no requests beyond the one they are waiting for.
fn owner_call() -> bool {
    !crate::storage::catalog_request_is_read_only()
        && !crate::storage::is_guest_call()
        && burrata_store::storage::GUEST_CATALOG
            .try_with(|_| ())
            .is_err()
}

/// A refusal, timeout or lost connection, as opposed to an answer.
pub(super) fn temporary(error: &str) -> bool {
    error == BUSY || error.contains("timed out") || error.contains("connection failed")
}

/// The copy first; the official server when the copy fails or takes too long.
async fn copy_first<T>(
    copy: impl Future<Output = Option<T>>,
    official: impl Future<Output = Result<T, String>>,
) -> Result<(T, bool), String> {
    tokio::pin!(copy);
    tokio::pin!(official);
    match tokio::time::timeout(HEDGE, &mut copy).await {
        Ok(Some(value)) => return Ok((value, true)),
        Ok(None) => return official.await.map(|value| (value, false)),
        Err(_) => {}
    }
    tokio::select! {
        value = &mut copy => match value {
            Some(value) => Ok((value, true)),
            None => official.await.map(|value| (value, false)),
        },
        result = &mut official => match result {
            Ok(value) => Ok((value, false)),
            Err(error) => copy.await.map(|value| (value, true)).ok_or(error),
        },
    }
}

impl ArtistService {
    pub(super) fn note_official(&self, refused: bool) {
        if let Ok(mut until) = self.official_refusing.lock() {
            *until = refused.then(|| Instant::now() + REFUSAL_MEMORY);
        }
    }

    fn official_refused_lately(&self) -> bool {
        self.official_refusing
            .lock()
            .is_ok_and(|until| until.is_some_and(|until| until > Instant::now()))
    }

    async fn copy_get(&self, path: &str) -> Option<Value> {
        let result = self.lidarr_get(path, &[]).await;
        if let Ok(mut backoff) = self.search_backoff.lock() {
            backoff.record(result.is_ok());
        }
        result.ok()
    }

    fn copy_paused(&self) -> bool {
        self.search_backoff
            .lock()
            .is_ok_and(|backoff| backoff.paused())
    }

    /// Fetch the official answer in the background so the next visit has what
    /// the copy lacks.
    fn enrich(&self, path: String, inc: &'static str, cache: &'static str, key: String, ttl: u64) {
        if !owner_call() {
            return;
        }
        let service = self.clone();
        tokio::spawn(async move {
            let _ = service
                .musicbrainz_json(&path, &[("inc", inc.into())], cache, &key, ttl)
                .await;
        });
    }

    /// The tracks an album page shows. [`Self::get_release_tracks`] stays
    /// official for matching, tagging and identity checks.
    pub async fn browse_release_tracks(
        &self,
        release: &ArtistReleaseRef,
        artist: Option<&ArtistRef>,
        credentials: &ArtistCredentials,
    ) -> Result<Vec<Track>, String> {
        let official = || self.get_release_tracks_with_artist_hint(release, artist, credentials);
        let id = release.release.id.as_str();
        if release.release.provider != "musicbrainz"
            || crate::storage::catalog_request_is_read_only()
            || !valid_crosswalk_mbid(id)
            || !artist.map_or_else(crate::storage::is_listening_guest_call, |artist| {
                validate_artist_ref(artist).is_ok()
            })
            || !lidarr_supports_release_credits(&release.credits)
        {
            return official().await;
        }
        let (group, edition) =
            match trusted_musicbrainz_release_entity(&release.source_url, id).as_deref() {
                Some("release-group") => (Some(id), self.known_edition(id)),
                Some("release") => (None, Some(id.to_owned())),
                _ => return official().await,
            };
        if let Some(edition) = &edition {
            if self
                .store
                .get_provider_cache(OFFICIAL_TRACKS, edition)?
                .is_some()
            {
                return official().await;
            }
        }
        let name = artist.and_then(|artist| selected_artist_name_for_release(release, artist));
        let copy = |forced: bool| {
            self.copy_release_tracks(group, edition.clone(), release, name.as_deref(), forced)
        };
        let mut result = copy_first(copy(false), official()).await;
        if let Err(error) = &result {
            // The pause after repeated copy failures must not leave no source.
            if temporary(error) && self.copy_paused() {
                if let Some(tracks) = copy(true).await {
                    result = Ok((tracks, true));
                }
            }
        }
        let (tracks, copied) = result?;
        if let Some(edition) = tracks
            .first()
            .filter(|_| copied)
            .and_then(|track| track.provenance["releaseId"].as_str())
        {
            self.enrich(
                format!("release/{edition}"),
                OFFICIAL_TRACKS_INC,
                OFFICIAL_TRACKS,
                edition.to_owned(),
                LIST_TTL,
            );
        }
        Ok(tracks)
    }

    fn known_edition(&self, group: &str) -> Option<String> {
        [
            "artists.release-group.lidarr.v1",
            "artists.release-group.musicbrainz",
        ]
        .into_iter()
        .find_map(|cache| {
            let data = self.store.get_provider_cache(cache, group).ok()??;
            choose_representative_release(&data["releases"])
        })
    }

    async fn copy_release_tracks(
        &self,
        group: Option<&str>,
        edition: Option<String>,
        release: &ArtistReleaseRef,
        selected_name: Option<&str>,
        forced: bool,
    ) -> Option<Vec<Track>> {
        let cached = edition
            .as_deref()
            .and_then(|edition| self.store.get_provider_cache(TRACKS, edition).ok()?);
        let data = match cached {
            Some(data) => data,
            None => {
                let group = group?;
                if !forced && self.copy_paused() {
                    return None;
                }
                let raw = self.copy_get(&format!("album/{group}")).await?;
                let editions = crate::lidarr_metadata::release_group(&raw, group)?;
                let _ = self.store.set_provider_cache(
                    "artists.release-group.lidarr.v1",
                    group,
                    &editions,
                    LIST_TTL,
                );
                let edition = choose_representative_release(&editions["releases"])?;
                let data = crate::lidarr_metadata::edition(&raw, group, &edition)?;
                let _ = self
                    .store
                    .set_provider_cache(TRACKS, &edition, &data, COPY_TTL);
                data
            }
        };
        let edition = data["id"].as_str()?;
        let mut tracks = parse_musicbrainz_release_tracks(
            &data,
            edition,
            &release.source_url,
            release.release.id != edition,
            selected_name,
        );
        if tracks.is_empty() {
            return None;
        }
        for track in &mut tracks {
            track.provenance["partialMetadata"] = json!(true);
        }
        Some(mark_library_album_snapshot(
            tracks,
            musicbrainz_album_track_count(&data),
        ))
    }

    /// The artist record a page shows, and whether it is the partial copy.
    pub(super) async fn browse_artist_data(&self, id: &str) -> Result<(Value, bool), String> {
        if crate::storage::catalog_request_is_read_only()
            || !valid_mbid(id)
            || self
                .store
                .get_provider_cache("artists.profile.musicbrainz", id)?
                .is_some()
        {
            return Ok((self.musicbrainz_artist_relations(id).await?, false));
        }
        let mut result = copy_first(
            self.copy_artist(id, false),
            self.musicbrainz_artist_relations(id),
        )
        .await;
        if let Err(error) = &result {
            if temporary(error) && self.copy_paused() {
                if let Some(data) = self.copy_artist(id, true).await {
                    result = Ok((data, true));
                }
            }
        }
        let (data, copied) = result?;
        if copied {
            self.enrich(
                format!("artist/{id}"),
                "aliases+genres+tags+artist-rels+url-rels",
                "artists.profile.musicbrainz",
                id.to_owned(),
                PROFILE_TTL,
            );
        }
        Ok((data, copied))
    }

    async fn copy_artist(&self, id: &str, forced: bool) -> Option<Value> {
        if let Ok(Some(data)) = self.store.get_provider_cache(ARTIST, id) {
            return Some(data);
        }
        if !forced && self.copy_paused() {
            return None;
        }
        let raw = self.copy_get(&format!("artist/{id}")).await?;
        let data = crate::lidarr_metadata::artist_page(&raw, id)?;
        let _ = self.store.set_provider_cache(ARTIST, id, &data, COPY_TTL);
        Some(data)
    }

    /// The copy's biography, for an artist no other source has a text about.
    pub(super) async fn copy_overview(&self, id: &str) -> Option<String> {
        if !valid_mbid(id) || crate::storage::catalog_request_is_read_only() {
            return None;
        }
        let data = self.copy_artist(id, false).await?;
        data["overview"].as_str().map(str::to_owned)
    }

    /// The copy's album list has no dates or credits, so it only stands in
    /// when the official server is slow or refusing. The flag says it did. An
    /// owner's official request carries on and fills the cache for next time.
    pub(super) async fn browse_album_index(
        &self,
        mbid: &str,
        offset: u32,
    ) -> Result<(AlbumIndex, bool), String> {
        if offset != 0
            || crate::storage::catalog_request_is_read_only()
            || self
                .store
                .get_provider_cache(OFFICIAL_ALBUMS, &format!("{mbid}:0"))?
                .is_some()
        {
            return Ok((
                self.fetch_musicbrainz_album_index(mbid, offset).await?,
                false,
            ));
        }
        // Listen before asking, or an immediate refusal is missed.
        let refusal = self.official_refusal.notified();
        tokio::pin!(refusal);
        refusal.as_mut().enable();
        let service = self.clone();
        let id = mbid.to_owned();
        let request = async move { service.fetch_musicbrainz_album_index(&id, 0).await };
        let mut official: Pin<Box<dyn Future<Output = Result<AlbumIndex, String>> + Send>> =
            if owner_call() {
                let task = tokio::spawn(request);
                Box::pin(async move { task.await.unwrap_or_else(|_| Err(BUSY.into())) })
            } else {
                Box::pin(request)
            };
        if !self.official_refused_lately() {
            tokio::select! {
                biased;
                result = &mut official => match result {
                    Err(error) if temporary(&error) => return self
                        .copy_album_index(mbid)
                        .await
                        .map(|index| (index, true))
                        .ok_or(error),
                    result => return result.map(|index| (index, false)),
                },
                _ = &mut refusal => {}
                _ = tokio::time::sleep(ALBUMS_HEDGE) => {}
            }
        }
        match self.copy_album_index(mbid).await {
            Some(index) => Ok((index, true)),
            None => official.await.map(|index| (index, false)),
        }
    }

    async fn copy_album_index(&self, mbid: &str) -> Option<AlbumIndex> {
        let data = match self.store.get_provider_cache(ALBUMS, mbid).ok()? {
            Some(data) => data,
            None => {
                let raw = self.copy_get(&format!("artist/{mbid}")).await?;
                let data = crate::lidarr_metadata::release_groups(&raw, mbid, MAX_ALBUMS)?;
                let _ = self.store.set_provider_cache(ALBUMS, mbid, &data, COPY_TTL);
                data
            }
        };
        let items: Vec<_> = data["release-groups"]
            .as_array()?
            .iter()
            .filter_map(parse_musicbrainz_release_group)
            .collect();
        let raw_len = items.len() as u32;
        (!items.is_empty()).then_some((items, false, raw_len, data["truncated"] == true))
    }
}
