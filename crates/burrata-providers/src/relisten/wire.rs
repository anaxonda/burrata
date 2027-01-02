use serde::Deserialize;

#[derive(Deserialize)]
pub(super) struct Artist {
    pub id: String,
    pub name: Option<String>,
    pub slug: Option<String>,
    pub musicbrainz_id: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct Collection {
    pub id: String,
    pub name: Option<String>,
    pub show_count: Option<u32>,
    pub artist_count: Option<u32>,
}

#[derive(Deserialize)]
pub(super) struct CollectionArtist {
    pub artist_id: String,
    pub name: Option<String>,
    pub slug: Option<String>,
    pub show_count: Option<u32>,
}

#[derive(Deserialize)]
pub(super) struct Venue {
    pub id: String,
    pub name: Option<String>,
    pub city: Option<String>,
    pub region: Option<String>,
    pub country: Option<String>,
    pub location: Option<String>,
    pub show_count: Option<u32>,
}

#[derive(Deserialize)]
pub(super) struct ArtistVenue {
    pub artist_id: String,
    pub artist_show_count: Option<u32>,
    pub venue: Option<Venue>,
}

#[derive(Deserialize)]
pub(super) struct ImportedVenue {
    pub artist_id: String,
    #[serde(flatten)]
    pub venue: Venue,
}

#[derive(Deserialize)]
pub(super) struct VenueEntry {
    pub artist_venue: Option<ArtistVenue>,
    pub imported_venue: Option<ImportedVenue>,
}

#[derive(Deserialize)]
pub(super) struct ImportedVenueShows {
    pub id: String,
    pub artist_id: String,
    pub shows: Option<Vec<Show>>,
}

#[derive(Deserialize)]
pub(super) struct Show {
    pub id: String,
    pub artist_id: String,
    pub display_date: Option<String>,
    pub date: Option<String>,
    pub artist_venue: Option<ArtistVenue>,
    pub imported_venue: Option<ImportedVenue>,
    pub source_count: Option<u32>,
}

#[derive(Deserialize)]
pub(super) struct ShowHit {
    pub show: Show,
}

#[derive(Deserialize)]
pub(super) struct ShowPage {
    pub items: Option<Vec<ShowHit>>,
    pub next_cursor: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct ShowDetails {
    #[serde(flatten)]
    pub show: Show,
    pub sources: Option<Vec<Source>>,
}

#[derive(Deserialize)]
pub(super) struct Source {
    pub id: String,
    pub artist_id: String,
    pub show_id: String,
    pub recording_type: Option<String>,
    pub taper: Option<String>,
    pub flac_type: Option<String>,
    /// Listeners' average, weighted so that a few reviews count less. Only orders tapes.
    pub avg_rating_weighted: Option<f64>,
    pub sets: Option<Vec<Set>>,
}

#[derive(Deserialize)]
pub(super) struct Set {
    pub index: Option<u32>,
    pub tracks: Option<Vec<Track>>,
}

#[derive(Deserialize)]
pub(super) struct Track {
    pub id: String,
    pub artist_id: String,
    pub show_id: String,
    pub source_id: String,
    pub track_position: Option<u32>,
    pub title: Option<String>,
    pub duration: Option<f64>,
    pub playable: Option<bool>,
    pub mp3_url: Option<String>,
    pub flac_url: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct SongEntry {
    pub song: Option<Song>,
    pub imported_song: Option<Song>,
}

#[derive(Deserialize)]
pub(super) struct Song {
    pub id: String,
    pub artist_id: String,
    pub name: Option<String>,
    pub aliases: Option<Vec<String>>,
    pub matched_show_count: Option<u32>,
    pub setlist_show_count: Option<u32>,
}

#[derive(Deserialize)]
pub(super) struct ImportedSongShows {
    pub id: String,
    pub artist_id: String,
    pub shows: Option<Vec<Show>>,
}

#[derive(Deserialize)]
pub(super) struct PerformancePage {
    pub items: Option<Vec<Performance>>,
    pub next_cursor: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct Performance {
    pub show_id: String,
    pub song_id: Option<String>,
    pub date: Option<String>,
    pub venue: Option<String>,
    pub eligible_source_count: Option<u32>,
}

#[derive(Deserialize)]
pub(super) struct Year {
    pub artist_id: String,
    pub year: Option<String>,
    pub show_count: u32,
}

#[derive(Deserialize)]
pub(super) struct YearShows {
    pub artist_id: String,
    pub year: Option<String>,
    pub shows: Option<Vec<Show>>,
}
