//! A Relisten song as an ordinary track, and the one way its audio address is found.
//!
//! The track stores which artist, show, tape and song it is, never an audio address. The
//! address is read from the public catalog when the song plays and checked hop by hop.
use super::{calendar_date, LiveError, Relisten, ShowDetails, Source, Track as TapeSong};
use burrata_core::{
    audio_quality::{HiResCap, QualityTarget},
    audio_source::TransportPolicy,
    models::Track,
};
use chrono::NaiveDate;
use futures_util::future::BoxFuture;
use serde_json::json;
use std::{sync::Arc, time::Duration};
use url::Url;

pub const PROVIDER: &str = super::PROVIDER;
const MAX_REDIRECTS: usize = 5;

pub const CONCERT_GONE: &str = "This concert is no longer available on Relisten.";
pub const TAPE_GONE: &str =
    "This tape is no longer on Relisten. Open the concert to choose another tape.";
pub const SONG_GONE: &str =
    "This song is no longer on this tape. Open the concert to choose another tape.";
pub const NO_AUDIO: &str =
    "This tape has no audio for this song. Open the concert to choose another tape.";
pub const UNREACHABLE: &str = "Relisten is temporarily unavailable. Try this song again later.";
pub const AUDIO_UNREACHABLE: &str = "The tape's audio could not be reached. Try again later.";
pub const AUDIO_REFUSED: &str = "The tape's audio address is not a trusted archive.org address.";
pub const ARCHIVE_REFUSED: &str = "The archive only offers this recording for listening.";
pub const AUDIO_FORBIDDEN: &str = "The archive refused this song's audio.";
pub const NOT_SENT_TO_SERVER: &str =
    "Concert songs can't be sent to a linked server yet. Download them on this device.";
pub const NOT_A_SOURCE: &str = "A concert song plays only from its own tape.";
pub const BAD_IDENTITY: &str = "This concert song has no valid tape identity.";

/// Addresses as the public API gives them. Never serialized: they stay inside this process.
#[derive(Clone, Debug, Default)]
pub struct Audio {
    pub mp3: Option<String>,
    pub flac: Option<String>,
}

impl Audio {
    /// Only usable addresses are kept.
    pub(super) fn new(mp3: Option<String>, flac: Option<String>, playable: bool) -> Self {
        let keep = |raw: Option<String>| raw.filter(|raw| playable && download_url(raw).is_some());
        Self {
            mp3: keep(mp3),
            flac: keep(flac),
        }
    }

    pub fn is_playable(&self) -> bool {
        self.mp3.is_some() || self.flac.is_some()
    }

    fn pick(&self, lossless: bool) -> Option<(&str, &'static str)> {
        let mp3 = self.mp3.as_deref().map(|url| (url, "mp3"));
        let flac = self.flac.as_deref().map(|url| (url, "flac"));
        if lossless {
            flac.or(mp3)
        } else {
            mp3.or(flac)
        }
    }
}

/// HTTPS on archive.org or one of its servers, with nothing else in the address.
fn archive_url(url: &Url) -> bool {
    TransportPolicy::ArchiveOnly.allows(url)
}

fn download_url(raw: &str) -> Option<Url> {
    (raw.len() <= 2000)
        .then(|| Url::parse(raw).ok())
        .flatten()
        .filter(|url| archive_url(url) && url.path().starts_with("/download/"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub artist_id: String,
    pub show_id: String,
    pub source_id: String,
    pub track_id: String,
}

impl Identity {
    pub fn parse(provider_id: &str) -> Option<Self> {
        let mut keys = provider_id.split('.');
        let mut next = |prefix: &str| {
            let id = format!("{prefix}{}", keys.next()?);
            super::canonical_id(&id, prefix).then_some(id)
        };
        let identity = Self {
            artist_id: next("artist_")?,
            show_id: next("show_")?,
            source_id: next("source_")?,
            track_id: next("track_")?,
        };
        keys.next().is_none().then_some(identity)
    }

    pub fn provider_id(&self) -> String {
        [
            self.artist_id.trim_start_matches("artist_"),
            self.show_id.trim_start_matches("show_"),
            self.source_id.trim_start_matches("source_"),
            self.track_id.trim_start_matches("track_"),
        ]
        .join(".")
    }
}

/// The ordinary track for the song at `index` of a tape. `None` when it cannot be played.
pub fn library_track(detail: &ShowDetails, source: &Source, index: usize) -> Option<Track> {
    let song: &TapeSong = source.tracks.get(index)?;
    if !song.playable {
        return None;
    }
    let identity = Identity {
        artist_id: detail.artist.id.clone(),
        show_id: detail.show.id.clone(),
        source_id: source.id.clone(),
        track_id: song.id.clone(),
    };
    let provider_id = identity.provider_id();
    let date = detail.show.date.format("%Y-%m-%d").to_string();
    let venue = detail.show.venue.as_ref().map(|venue| venue.name.clone());
    let position = u32::try_from(index + 1).ok()?;
    let total = u32::try_from(source.tracks.len()).ok()?;
    let mut provenance = json!({
        // Tape songs are streamed only: the page hides Download.
        // The tape is the song: nothing may search for another recording or rename it.
        "explicitSourceLock": true,
        "playbackMode": "source",
        "concert": {
            "artistId": identity.artist_id, "showId": identity.show_id,
            "sourceId": identity.source_id, "trackId": identity.track_id,
            "date": date, "venue": venue, "tape": source.name,
            "position": position, "total": total, "url": source.url,
        },
    });
    if let Some(url) = &song.title_source {
        provenance["concert"]["titleSource"] = json!({"name": "setlist.fm", "url": url});
    }
    Some(Track {
        id: format!("{PROVIDER}:{provider_id}"),
        provider: PROVIDER.into(),
        provider_id,
        source_url: source.url.clone(),
        artist: detail.artist.name.clone(),
        title: song.title.clone(),
        version: Some(format!("Live {date}")),
        album: Some(match &venue {
            Some(venue) => format!("{date} {venue}"),
            None => date.clone(),
        }),
        album_artist: Some(detail.artist.name.clone()),
        recording_date: Some(date),
        track_number: Some(position),
        track_total: Some(total),
        duration_seconds: song.duration_seconds,
        local_availability: "none".into(),
        provenance,
        ..Default::default()
    })
}

/// The song as the archive itself describes it, with nothing from this library.
pub async fn public_track(relisten: &Relisten, provider_id: &str) -> Option<Track> {
    let identity = Identity::parse(provider_id)?;
    let detail = relisten
        .load_show(&identity.artist_id, &identity.show_id)
        .await
        .ok()?;
    let source = detail
        .sources
        .iter()
        .find(|source| source.id == identity.source_id)?;
    let index = source
        .tracks
        .iter()
        .position(|song| song.id == identity.track_id)?;
    library_track(&detail, source, index)
}

/// One request without following redirects: the status and where it points.
pub type Hop = Arc<
    dyn Fn(Url) -> BoxFuture<'static, Result<(u16, Option<String>), &'static str>> + Send + Sync,
>;

async fn https_hop(url: Url) -> Result<(u16, Option<String>), &'static str> {
    let addresses = crate::net_safety::resolve_public_addresses(&url)
        .await
        .map_err(|_| AUDIO_UNREACHABLE)?;
    let client = reqwest::Client::builder()
        .user_agent(concat!("Burrata/", env!("CARGO_PKG_VERSION")))
        .no_proxy()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .resolve_to_addrs(url.host_str().ok_or(AUDIO_REFUSED)?, &addresses)
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| AUDIO_UNREACHABLE)?;
    let response = client
        .head(url)
        .send()
        .await
        .map_err(|_| AUDIO_UNREACHABLE)?;
    let location = response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    Ok((response.status().as_u16(), location))
}

/// The final address of a tape's audio. Every hop must stay on archive.org.
pub async fn follow(raw: &str, hop: &Hop) -> Result<Url, &'static str> {
    let mut url = download_url(raw).ok_or(AUDIO_REFUSED)?;
    for _ in 0..=MAX_REDIRECTS {
        match hop(url.clone()).await? {
            (200..=299, _) => return Ok(url),
            (301 | 302 | 303 | 307 | 308, Some(location)) => {
                url = url.join(&location).map_err(|_| AUDIO_REFUSED)?;
                if !archive_url(&url) {
                    return Err(AUDIO_REFUSED);
                }
            }
            (401 | 403, _) => return Err(AUDIO_FORBIDDEN),
            (404 | 410, _) => return Err(NO_AUDIO),
            _ => return Err(AUDIO_UNREACHABLE),
        }
    }
    Err(AUDIO_REFUSED)
}

pub struct ConcertAudio {
    pub url: Url,
    pub codec: &'static str,
    pub duration_seconds: Option<f64>,
}

/// FLAC for a lossless quality choice (the mobile-data one included), unless the tape's
/// 24-bit files are above a CD cap; otherwise MP3.
fn wants_flac(quality: QualityTarget, flac_24_bit: bool) -> bool {
    quality.wants_lossless() && !(flac_24_bit && quality.hi_res_cap == HiResCap::Cd)
}

/// Find the audio of exactly this artist, show, tape and song.
pub async fn audio(
    relisten: &Relisten,
    provider_id: &str,
    quality: QualityTarget,
) -> Result<ConcertAudio, &'static str> {
    locate(relisten, provider_id, |flac_24_bit| {
        wants_flac(quality, flac_24_bit)
    })
    .await
}

/// The tape's best file, for saving it as the archive has it.
pub(super) async fn original(
    relisten: &Relisten,
    provider_id: &str,
) -> Result<ConcertAudio, &'static str> {
    locate(relisten, provider_id, |_| true).await
}

async fn locate(
    relisten: &Relisten,
    provider_id: &str,
    lossless: impl Fn(bool) -> bool,
) -> Result<ConcertAudio, &'static str> {
    let identity = Identity::parse(provider_id).ok_or(BAD_IDENTITY)?;
    let detail = relisten
        .load_show(&identity.artist_id, &identity.show_id)
        .await
        .map_err(|error| match error {
            LiveError::NotFound => CONCERT_GONE,
            _ => UNREACHABLE,
        })?;
    let source = detail
        .sources
        .iter()
        .find(|source| source.id == identity.source_id)
        .ok_or(TAPE_GONE)?;
    let song = source
        .tracks
        .iter()
        .find(|song| song.id == identity.track_id)
        .ok_or(SONG_GONE)?;
    let lossless = lossless(source.flac_24_bit);
    let (raw, codec) = song.audio.pick(lossless).ok_or(NO_AUDIO)?;
    let hop = relisten.hop();
    Ok(ConcertAudio {
        url: follow(raw, &hop).await?,
        codec,
        duration_seconds: song.duration_seconds,
    })
}

pub(crate) fn default_hop() -> Hop {
    Arc::new(|url| Box::pin(https_hop(url)))
}

/// Dates are part of every listing address.
pub fn show_date(value: &str) -> Option<NaiveDate> {
    calendar_date(value)
}
