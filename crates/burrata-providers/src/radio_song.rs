//! One shared step that turns a radio-identified song (artist and title from
//! the station, no catalog ids, no performer credits) into a catalog recording
//! before it is saved, liked, queued or played. Every device runs it through the
//! same function, so a saved radio song has the credits the playback identity
//! policy needs wherever it was saved. It uses MusicBrainz, which needs no
//! account, with Deezer (also no account) as the fallback; the identity policy itself is unchanged: a recording is adopted only
//! when exactly one candidate matches the visible artist, title and (when known)
//! ISRC, album and length.
use crate::{
    acquisition::AcquisitionManager,
    artists::ArtistService,
    connections::ConnectionManager,
    discovery::{DiscoveryRequest, DiscoveryService},
};
use burrata_core::{
    matching::normalize,
    models::{Candidate, Track},
    recording_identity::{self, parse_recording_text, search_fold, AnnotationKind},
};
use burrata_store::storage::Store;
use serde_json::{json, Value};
use std::{collections::BTreeSet, sync::Arc, time::Duration};

/// The catalog answered and has no such recording.
pub const NO_MATCH: &str = "No catalog recording matches this song";
/// The catalog answered with several recordings that fit equally well.
pub const SEVERAL_MATCHES: &str = "More than one catalog recording matches this song";

#[derive(Debug, Clone, PartialEq)]
pub enum Resolution {
    /// Not a radio song, or it already has catalog credits.
    NotNeeded,
    /// The catalog recording to use instead, linked back to the radio observation.
    Resolved(Box<Track>),
    /// Nothing matched confidently; the song stays as it is and needs a source.
    Unresolved(String),
}

/// A radio song the catalog has not verified.
pub fn needs_resolution(track: &Track) -> bool {
    track.provider == "radio_song" && track.provenance["catalog"]["verified"] != true
}

fn credit_names(track: &Track) -> Vec<String> {
    let mut names = vec![normalize(&track.artist)];
    if let Some(credits) = track.provenance["catalog"]["artists"].as_array() {
        names.extend(
            credits
                .iter()
                .filter_map(|c| c["name"].as_str())
                .map(normalize),
        );
    }
    names
}

/// The single catalog recording among `rows` that is confidently the radio song, or why none is.
pub fn pick(radio: &Track, rows: &[Track]) -> Result<Track, String> {
    pick_from(radio, rows, "musicbrainz")
}

/// Same policy against one provider's rows (MusicBrainz first, Deezer as the no-account fallback).
pub fn pick_from(radio: &Track, rows: &[Track], provider: &str) -> Result<Track, String> {
    let wanted_title = normalize(&radio.title);
    let wanted_artist = normalize(&radio.artist);
    let wanted_album = radio
        .album
        .as_deref()
        .map(normalize)
        .filter(|a| !a.is_empty());
    let mut matches: Vec<&Track> = rows
        .iter()
        .filter(|row| {
            row.provider == provider
                && row.provenance["catalog"]["verified"] == true
                && normalize(&row.title) == wanted_title
                && version_is_explained(radio, row)
                && credit_names(row).contains(&wanted_artist)
                && match (radio.duration_seconds, row.duration_seconds) {
                    (Some(a), Some(b)) => (a - b).abs() <= 3.0,
                    _ => true,
                }
        })
        .collect();
    if let Some(isrc) = radio.isrc.as_deref() {
        let exact: Vec<&Track> = matches
            .iter()
            .copied()
            .filter(|row| {
                row.isrc.as_deref() == Some(isrc)
                    || row.provenance["catalog"]["isrcs"]
                        .as_array()
                        .is_some_and(|l| l.iter().any(|v| v == isrc))
            })
            .collect();
        if !exact.is_empty() {
            matches = exact;
        }
    }
    let mut distinct: Vec<&Track> = Vec::new();
    for row in matches {
        if !distinct
            .iter()
            .any(|seen| seen.provider_id == row.provider_id)
        {
            distinct.push(row);
        }
    }
    if distinct.len() > 1 {
        if let Some(album) = &wanted_album {
            let same: Vec<&Track> = distinct
                .iter()
                .copied()
                .filter(|row| row.album.as_deref().map(normalize).as_ref() == Some(album))
                .collect();
            if same.len() == 1 {
                distinct = same;
            }
        }
    }
    match distinct.as_slice() {
        [one] => Ok((*one).clone()),
        [] => Err(NO_MATCH.into()),
        _ => Err(SEVERAL_MATCHES.into()),
    }
}

/// The catalog recording with a link back to the radio observation.
pub fn link_back(radio: &Track, mut catalog: Track) -> Track {
    if catalog.album.is_none() {
        catalog.album = radio.album.clone();
    }
    if !catalog.provenance.is_object() {
        catalog.provenance = json!({});
    }
    catalog.provenance["radioObservation"] = json!({
        "trackId": radio.id,
        "stationId": radio.provenance["radioStationId"],
        "stationName": radio.provenance["radioStationName"],
        "observedAt": radio.provenance["radioObservedAt"],
        "confidence": radio.provenance["radioMetadataConfidence"],
    });
    catalog
}

/// Marks a request whose length (and spelling) came from a catalog lead. It lives only in the
/// playback request: never saved, and it caps every match at Probable.
pub const LEAD_KEY: &str = "playbackRadioLead";
/// Raise when the lead rules change, so songs refused under the old rules are prepared again.
pub const LEAD_RULES_VERSION: u32 = 1;

pub fn is_playback_lead(track: &Track) -> bool {
    track.provenance[LEAD_KEY].is_object()
}

/// Keeps a source found through a lead from being saved as the song's verified source.
pub fn mark_unverified(candidate: &mut Candidate) {
    let metadata = candidate.source_metadata.get_or_insert_with(|| json!({}));
    if !metadata.is_object() {
        *metadata = json!({});
    }
    metadata[LEAD_KEY] = json!(true);
}

/// "2017 Remastered Version" and "2017 Remaster" are one label; years stay distinct.
fn version_key(label: &str) -> String {
    let label = label.trim().trim_matches(['(', ')', '[', ']']);
    let words = normalize(label);
    words
        .strip_suffix(" version")
        .and_then(recording_identity::remaster_version_key)
        .unwrap_or_else(|| recording_identity::canonical_version_key(label))
}

fn plain_version(key: &str) -> bool {
    matches!(
        key,
        "" | "original"
            | "original mix"
            | "original version"
            | "album version"
            | "main version"
            | "studio version"
            | "explicit"
            | "clean"
    )
}

/// The row's version text says nothing the title does not already say. MusicBrainz puts "live, 2002…"
/// in a disambiguation next to an unmarked title: such a row is not the song the station named.
fn version_is_explained(radio: &Track, row: &Track) -> bool {
    let Some(version) = row.version.as_deref().map(str::trim) else {
        return true;
    };
    let key = version_key(version);
    if plain_version(&key)
        || version.starts_with(['(', '[']) && row.title.trim_end().ends_with(version)
        || radio
            .version
            .as_deref()
            .is_some_and(|v| version_key(v) == key)
    {
        return true;
    }
    let titled = parse_recording_text(&row.title);
    let explained = titled.semantic_versions().any(|v| version_key(v) == key);
    explained
}

/// A title split into what has to agree: its folded base, its guests and its version labels.
struct TitleFacts {
    raw_base: String,
    base: String,
    guests: Vec<String>,
    versions: Vec<(String, String)>,
}

impl TitleFacts {
    /// `None` when the title or version holds text whose meaning is unknown.
    fn read(title: &str, version: Option<&str>) -> Option<Self> {
        let parsed = parse_recording_text(title);
        let mut annotations = parsed.annotations.clone();
        let label = version
            .map(|v| v.trim().trim_matches(['(', ')', '[', ']']).trim())
            .filter(|v| !v.is_empty() && !plain_version(&version_key(v)));
        if let Some(label) = label {
            if !normalize(title).ends_with(&format!(" {}", normalize(label))) {
                let extra = parse_recording_text(&format!("Title ({label})"));
                if extra.parsing_incomplete || extra.base_title != "Title" {
                    return None;
                }
                annotations.extend(extra.annotations);
            }
        }
        let mut facts = Self {
            base: search_fold(&parsed.base_title),
            raw_base: parsed.base_title,
            guests: Vec::new(),
            versions: Vec::new(),
        };
        if parsed.parsing_incomplete || facts.base.is_empty() {
            return None;
        }
        for annotation in annotations {
            match annotation.kind {
                AnnotationKind::FeaturedCredit => facts.guests.push(annotation.value),
                AnnotationKind::SemanticVersion => {
                    let key = version_key(&annotation.value);
                    if !plain_version(&key) {
                        facts.versions.push((key, annotation.value));
                    }
                }
                AnnotationKind::Presentation => {}
                _ => return None,
            }
        }
        Some(facts)
    }

    fn version_keys(&self) -> BTreeSet<&str> {
        self.versions.iter().map(|(key, _)| key.as_str()).collect()
    }
}

fn split_names(text: &str) -> Vec<String> {
    let mut text = format!(" {} ", text.to_lowercase());
    for separator in [
        " featuring ",
        " feat. ",
        " feat ",
        " ft. ",
        " ft ",
        " & ",
        " and ",
        " x ",
        " / ",
        ";",
        ",",
    ] {
        text = text.replace(separator, " \u{1f} ");
    }
    text.split('\u{1f}')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Which of `names` the credit `text` stands for, when it stands for nothing else.
fn credited(text: &str, names: &[String], key: fn(&str) -> String) -> Option<BTreeSet<usize>> {
    let find = |name: &str| {
        let wanted = key(name);
        (!wanted.is_empty())
            .then(|| names.iter().position(|n| key(n) == wanted))
            .flatten()
    };
    if let Some(index) = find(text) {
        return Some(BTreeSet::from([index]));
    }
    let parts = split_names(text);
    (!parts.is_empty())
        .then(|| parts.iter().map(|part| find(part)).collect())
        .flatten()
}

fn same_album(radio: &Track, row: &Track) -> bool {
    let key = |track: &Track| track.album.as_deref().map(search_fold).unwrap_or_default();
    !key(radio).is_empty() && key(radio) == key(row)
}

/// The performers a row credits, main artist first.
fn row_names(row: &Track) -> Vec<String> {
    let names: Vec<String> = row.provenance["catalog"]["artists"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|credit| credit["name"].as_str().map(str::to_owned))
        .collect();
    if names.is_empty() {
        vec![row.artist.clone()]
    } else {
        names
    }
}

/// The requested artist as the row spells it, when the row credits exactly the requested performers.
/// A longer act name ("X Gipsy Project" for "X") needs the station's own album as proof.
fn matching_artist(
    radio: &Track,
    row: &Track,
    names: &[String],
    require_guests: bool,
) -> Option<String> {
    let mut names = names.to_vec();
    for guest in TitleFacts::read(&row.title, row.version.as_deref())?.guests {
        if credited(&guest, &names, search_fold).is_none() {
            names.push(guest);
        }
    }
    let wanted = search_fold(&radio.artist);
    let main = credited(&radio.artist, &names, search_fold).or_else(|| {
        let first = search_fold(names.first()?);
        (!wanted.is_empty() && same_album(radio, row) && first.starts_with(&format!("{wanted} ")))
            .then(|| BTreeSet::from([0]))
    })?;
    if !main.contains(&0) {
        return None;
    }
    if require_guests {
        let mut covered = main.clone();
        for guest in TitleFacts::read(&radio.title, radio.version.as_deref())?.guests {
            covered.extend(credited(&guest, &names, search_fold)?);
        }
        if covered.len() != names.len() {
            return None;
        }
    }
    if credited(&radio.artist, &names, normalize).is_some() {
        return Some(radio.artist.clone());
    }
    let spelled: Vec<&str> = main.iter().map(|index| names[*index].as_str()).collect();
    Some(spelled.join(", "))
}

/// The one catalog row that can lend a saved radio song its length for a single playback. Looser than
/// [`pick_from`] in spelling only; the result is never adopted as the song's identity. Deezer's
/// search rows do not list guests, so the caller must confirm those with [`lead_request`].
fn pick_playback_lead<'a>(radio: &Track, rows: &'a [Track], provider: &str) -> Option<&'a Track> {
    let manual = &radio.provenance["manualFields"];
    if radio.provider != "radio_song"
        || radio.duration_seconds.is_some()
        || [
            "artist",
            "artistCredits",
            "title",
            "version",
            "durationSeconds",
        ]
        .iter()
        .any(|field| manual[*field] == true)
    {
        return None;
    }
    let wanted = TitleFacts::read(&radio.title, radio.version.as_deref())?;
    let station_album = radio.album.as_deref().is_some_and(|a| !a.trim().is_empty());
    let mut found: Vec<&Track> = Vec::new();
    for row in rows {
        let Some(facts) = TitleFacts::read(&row.title, row.version.as_deref()) else {
            continue;
        };
        if row.provider == provider
            && row.provenance["catalog"]["verified"] == true
            && row.provenance["catalog"]["video"] != true
            && facts.base == wanted.base
            && facts.version_keys() == wanted.version_keys()
            && row
                .duration_seconds
                .is_some_and(|d| d.is_finite() && d > 30.0 && d <= 86_400.0)
            && (!station_album || same_album(radio, row))
            && matching_artist(radio, row, &row_names(row), provider != "deezer").is_some()
            && !found.iter().any(|seen| seen.provider_id == row.provider_id)
        {
            found.push(row);
        }
    }
    let first = *found.first()?;
    let code = |row: &Track| {
        row.isrc
            .as_deref()
            .and_then(recording_identity::normalize_isrc)
    };
    let one_recording =
        found.len() == 1 || code(first).is_some() && found.iter().all(|r| code(r) == code(first));
    one_recording.then_some(first)
}

/// The radio song as this one playback asks for it: the row's length and, where the station spelled
/// them differently, its artist and title. The row's ISRC and identity are deliberately not copied.
fn lead_request(radio: &Track, row: &Track, names: &[String]) -> Option<Track> {
    let artist = matching_artist(radio, row, names, true)?;
    let wanted = TitleFacts::read(&radio.title, radio.version.as_deref())?;
    let found = TitleFacts::read(&row.title, row.version.as_deref())?;
    let mut request = radio.clone();
    request.artist = artist;
    let respelled = normalize(&wanted.raw_base) != normalize(&found.raw_base);
    if respelled || !wanted.versions.is_empty() {
        let mut title = if respelled {
            found.raw_base
        } else {
            wanted.raw_base
        };
        for guest in &wanted.guests {
            title.push_str(&format!(" (feat. {guest})"));
        }
        for (_, label) in &found.versions {
            title.push_str(&format!(" ({label})"));
        }
        request.title = title;
    }
    request.duration_seconds = row.duration_seconds;
    if !request.provenance.is_object() {
        request.provenance = json!({});
    }
    request.provenance[LEAD_KEY] = json!({"provider": row.provider, "id": row.provider_id});
    Some(request)
}

/// The performers of Deezer's own page for `row`, or nothing when it is another recording.
fn deezer_performers(row: &Track, body: &Value) -> Option<Vec<String>> {
    if body["id"].as_u64()?.to_string() != row.provider_id
        || (body["duration"].as_f64()? - row.duration_seconds?).abs() > 1.0
    {
        return None;
    }
    let credits = body["contributors"].as_array()?;
    if credits.is_empty() || credits.len() > 24 {
        return None;
    }
    credits
        .iter()
        .map(|credit| credit["name"].as_str().map(str::to_owned))
        .collect()
}

/// MusicBrainz titles leave out guests and seldom name a remaster, so those are not searched for.
/// Any other version label stays: among many recordings of one song it finds the right one.
fn musicbrainz_title(title: &str) -> String {
    let parsed = parse_recording_text(title);
    let droppable = !parsed.annotations.is_empty()
        && parsed.annotations.iter().all(|a| match a.kind {
            AnnotationKind::FeaturedCredit => true,
            AnnotationKind::SemanticVersion => version_key(&a.value).starts_with("remastered"),
            _ => false,
        });
    if droppable && !parsed.parsing_incomplete && !parsed.base_title.is_empty() {
        parsed.base_title
    } else {
        title.to_owned()
    }
}

/// Search MusicBrainz for the radio song and adopt the one confident match (cached in the catalog).
pub async fn resolve(
    store: &Arc<Store>,
    artists: &Arc<ArtistService>,
    acquisition: &Arc<AcquisitionManager>,
    connections: &Arc<ConnectionManager>,
    radio: &Track,
) -> Resolution {
    let discovery = DiscoveryService::new(
        artists.clone(),
        acquisition.clone(),
        store.clone(),
        connections.clone(),
    );
    look_up(store, &discovery, radio, None, &mut Vec::new()).await
}

/// The track to play a saved radio song as: its catalog recording, else a request-only lead (see
/// [`LEAD_KEY`]) when the catalogs only spell the song differently.
pub(crate) async fn resolve_for_playback(
    store: &Store,
    discovery: &DiscoveryService,
    radio: &Track,
    source_timeout: Duration,
) -> Option<Track> {
    let mut pages = Vec::new();
    match look_up(store, discovery, radio, Some(source_timeout), &mut pages).await {
        Resolution::Resolved(track) => return Some(*track),
        Resolution::NotNeeded => return None,
        Resolution::Unresolved(_) => {}
    }
    for (provider, rows) in &pages {
        let Some(row) = pick_playback_lead(radio, rows, provider) else {
            continue;
        };
        let names = if *provider == "deezer" {
            let deadline = tokio::time::Instant::now() + source_timeout;
            let path = format!("/track/{}", row.provider_id);
            let page = crate::isrc_crosswalk::fetch_path(&path, &[], deadline).await;
            page.ok().and_then(|body| deezer_performers(row, &body))
        } else {
            Some(row_names(row))
        };
        if let Some(request) = names.and_then(|names| lead_request(radio, row, &names)) {
            return Some(request);
        }
    }
    None
}

/// Strict lookup. The rows each catalog returned are left in `seen`.
async fn look_up(
    store: &Store,
    discovery: &DiscoveryService,
    radio: &Track,
    source_timeout: Option<Duration>,
    seen: &mut Vec<(&'static str, Vec<Track>)>,
) -> Resolution {
    if !needs_resolution(radio) {
        return Resolution::NotNeeded;
    }
    // Tests and offline runs set this so a save never reaches the catalog providers.
    if std::env::var_os("BURRATA_NO_RADIO_RESOLUTION").is_some() {
        return Resolution::Unresolved("Radio song resolution is turned off".into());
    }
    if radio.artist.trim().is_empty() || radio.title.trim().is_empty() {
        return Resolution::Unresolved("The station gave no artist or title".into());
    }
    let mut last = String::from(NO_MATCH);
    let mut unreachable = false;
    for (source, query) in [
        (
            "musicbrainz",
            format!(
                "artist:\"{}\" AND recording:\"{}\"",
                radio.artist.replace(['"', '\\'], " "),
                musicbrainz_title(&radio.title).replace(['"', '\\'], " ")
            ),
        ),
        ("deezer", format!("{} {}", radio.artist, radio.title)),
    ] {
        let request = DiscoveryRequest {
            query,
            source_ids: vec![source.into()],
            kinds: vec!["track".into()],
            cursor: None,
            limit: Some(25),
            isrc: None,
            exact_video_url: false,
            uploaded: None,
        };
        let (pages, _) = match source_timeout {
            Some(timeout) => {
                discovery
                    .async_shared_search_with_deadline(request, timeout)
                    .await
            }
            None => discovery.async_shared_search(request).await,
        };
        let rows: Vec<Track> = pages
            .iter()
            .flat_map(|p| p.results.iter().filter_map(|r| r.track.clone()))
            .collect();
        if rows.is_empty() && pages.iter().any(|p| !p.warnings.is_empty()) {
            unreachable = true;
            continue;
        }
        match pick_from(radio, &rows, source) {
            Ok(catalog) => {
                let linked = link_back(radio, catalog);
                return match store.cache_track(&linked) {
                    Ok(saved) => Resolution::Resolved(Box::new(saved)),
                    Err(error) => Resolution::Unresolved(error),
                };
            }
            Err(reason) => last = reason,
        }
        seen.push((source, rows));
    }
    // "No match" and "several" are only answers once every catalog was asked.
    if unreachable && (last == NO_MATCH || last == SEVERAL_MATCHES) {
        last = "The catalog could not be reached".into();
    }
    Resolution::Unresolved(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn radio(artist: &str, title: &str, album: Option<&str>) -> Track {
        Track {
            id: "radio_song:x".into(),
            provider: "radio_song".into(),
            provider_id: "x".into(),
            artist: artist.into(),
            title: title.into(),
            album: album.map(str::to_owned),
            ..Track::default()
        }
    }

    fn musicbrainz(id: &str, credits: &[&str], title: &str, album: &str, seconds: f64) -> Track {
        let artists: Vec<Value> = credits.iter().map(|name| json!({"name": name})).collect();
        Track {
            id: format!("musicbrainz:{id}"),
            provider: "musicbrainz".into(),
            provider_id: id.into(),
            artist: credits.join(" feat. "),
            title: title.into(),
            album: Some(album.into()),
            duration_seconds: Some(seconds),
            provenance: json!({"catalog":{"verified":true,"artists":artists}}),
            ..Track::default()
        }
    }

    fn deezer(id: &str, artist: &str, title: &str, album: &str, seconds: f64, isrc: &str) -> Track {
        Track {
            id: format!("deezer:{id}"),
            provider: "deezer".into(),
            provider_id: id.into(),
            artist: artist.into(),
            title: title.into(),
            album: Some(album.into()),
            duration_seconds: Some(seconds),
            isrc: Some(isrc.into()),
            provenance: json!({"catalog":{"verified":true}}),
            ..Track::default()
        }
    }

    fn lead(radio: &Track, rows: &[Track], provider: &str, deezer: &[&str]) -> Option<Track> {
        let row = pick_playback_lead(radio, rows, provider)?;
        let names = if provider == "deezer" {
            deezer.iter().map(|name| (*name).to_owned()).collect()
        } else {
            row_names(row)
        };
        lead_request(radio, row, &names)
    }

    fn disambiguated(mut row: Track, version: &str) -> Track {
        row.version = Some(version.into());
        row
    }

    #[test]
    fn a_guest_in_the_station_title_is_found_in_the_catalog_credits() {
        let song = radio("Mogwai", "Underground (feat. Iggy Pop)", None);
        let row = musicbrainz(
            "a",
            &["Mogwai", "Iggy Pop"],
            "Underground",
            "Underground",
            305.552,
        );
        assert!(pick(&song, std::slice::from_ref(&row)).is_err());
        let request = lead(&song, std::slice::from_ref(&row), "musicbrainz", &[]).unwrap();
        assert_eq!(request.duration_seconds, Some(305.552));
        assert_eq!((&request.id, &request.artist), (&song.id, &song.artist));
        assert_eq!(request.title, song.title);
        assert!(is_playback_lead(&request));
        // Still an unverified radio song without a borrowed identifier.
        assert!(needs_resolution(&request));
        assert_eq!(request.isrc, None);

        let song = radio("Marina Herlop", "Vas Volant (feat. Adri GOOR)", None);
        let row = musicbrainz(
            "b",
            &["Marina Herlop", "Adri Goor"],
            "Vas volant",
            "Dja Dja",
            218.706,
        );
        let request = lead(&song, &[row], "musicbrainz", &[]).unwrap();
        assert_eq!(request.duration_seconds, Some(218.706));

        let song = radio("Mogwai", "Underground (feat. Iggy Pop)", None);
        for credits in [
            &["Mogwai"][..],
            &["Mogwai", "Someone Else"],
            &["Mogwai", "Iggy Pop", "Someone Else"],
            &["Other Band", "Iggy Pop"],
        ] {
            let row = musicbrainz("c", credits, "Underground", "Underground", 305.0);
            assert!(
                lead(&song, &[row], "musicbrainz", &[]).is_none(),
                "{credits:?}"
            );
        }
    }

    #[test]
    fn deezer_guests_come_from_the_track_page() {
        let song = radio("Marina Herlop", "Vas Volant (feat. Adri GOOR)", None);
        let row = deezer(
            "7",
            "Marina Herlop",
            "Vas volant",
            "Dja Dja",
            218.0,
            "DEG932603635",
        );
        let rows = std::slice::from_ref(&row);
        assert!(lead(&song, rows, "deezer", &["Marina Herlop", "Adri GOOR"]).is_some());
        assert!(lead(&song, rows, "deezer", &["Marina Herlop"]).is_none());
        let page = |id: u64, seconds: u64| json!({"id":id,"duration":seconds,"contributors":[{"name":"Marina Herlop"},{"name":"Adri GOOR"}]});
        assert_eq!(deezer_performers(&row, &page(7, 218)).unwrap().len(), 2);
        assert!(deezer_performers(&row, &page(8, 218)).is_none());
        assert!(deezer_performers(&row, &page(7, 300)).is_none());
        // Two recordings with different codes are not one answer.
        let other = deezer(
            "8",
            "Marina Herlop",
            "Vas volant",
            "Vas volant",
            218.0,
            "DEG932603634",
        );
        assert!(pick_playback_lead(&song, &[row, other], "deezer").is_none());
    }

    #[test]
    fn a_remaster_needs_the_same_year_and_no_other_version() {
        let song = radio("David Bowie", "Fashion (2017 Remastered Version)", None);
        let album = "Scary Monsters (And Super Creeps) (2017 Remaster)";
        let right = deezer(
            "1",
            "David Bowie",
            "Fashion (2017 Remaster)",
            album,
            290.0,
            "USJT11700047",
        );
        let single = "Fashion (Single Version; 2014 Remaster)";
        let single = deezer("2", "David Bowie", single, "Legacy", 206.0, "USJT11400014");
        let request = lead(&song, &[single.clone(), right], "deezer", &["David Bowie"]).unwrap();
        assert_eq!(request.duration_seconds, Some(290.0));
        assert_eq!(request.title, "Fashion (2017 Remaster)");
        assert!(lead(&song, &[single], "deezer", &["David Bowie"]).is_none());
        for title in [
            "Fashion",
            "Fashion (1999 Remaster)",
            "Fashion (Remastered)",
            "Fashion (Live)",
            "Fashion (Karaoke Version)",
            "Fashion (Instrumental)",
            "Fashion (Someone Remix)",
        ] {
            let row = deezer("3", "David Bowie", title, album, 290.0, "USJT11700047");
            assert!(
                lead(&song, &[row], "deezer", &["David Bowie"]).is_none(),
                "{title}"
            );
        }
        let plain = radio("David Bowie", "Fashion", None);
        for title in [
            "Fashion (Live)",
            "Fashion (Karaoke Version)",
            "Fashion (Dark Eyes)",
        ] {
            let row = deezer("4", "David Bowie", title, album, 290.0, "USJT11700047");
            assert!(
                lead(&plain, &[row], "deezer", &["David Bowie"]).is_none(),
                "{title}"
            );
        }
        let cover = deezer("5", "Tribute Band", "Fashion", album, 290.0, "USJT11700047");
        assert!(lead(&plain, &[cover], "deezer", &["Tribute Band"]).is_none());
    }

    #[test]
    fn a_longer_act_name_needs_the_stations_album() {
        let album = "Gipsy Project & Friends";
        let act = "Biréli Lagrène Gipsy Project";
        let rows = [
            deezer("1", act, "Les yeux noirs", album, 174.0, "FR14F0200590"),
            deezer(
                "2",
                act,
                "Les yeux noirs",
                "5 Original Album Classics",
                174.0,
                "FR14F0200590",
            ),
        ];
        let song = radio("Bireli Lagrene", "Les Yeux Noirs", Some(album));
        let request = lead(&song, &rows, "deezer", &[act]).unwrap();
        assert_eq!(request.artist, act);
        assert_eq!(request.duration_seconds, Some(174.0));
        for other in [None, Some("Another Album")] {
            let song = radio("Bireli Lagrene", "Les Yeux Noirs", other);
            assert!(lead(&song, &rows, "deezer", &[act]).is_none(), "{other:?}");
        }
        for artist in [
            "Django Reinhardt",
            "The Rosenberg Trio",
            "Bireli Lagrenette",
        ] {
            let row = deezer("3", artist, "Les yeux noirs", album, 174.0, "FR14F0200590");
            assert!(
                lead(&song, &[row], "deezer", &[artist]).is_none(),
                "{artist}"
            );
        }
    }

    #[test]
    fn a_live_disambiguation_is_never_the_song_the_station_named() {
        let note = "live, 2002-07-09: “La Nuit Manouche”, Théâtre antique de Vienne";
        let row = |credits: &[&str]| {
            musicbrainz("live", credits, "Les yeux noirs", "Live à Vienne", 528.0)
        };
        let trio = ["Biréli Lagrène", "Angelo Debarre", "Stochelo Rosenberg"];
        let song = radio("Biréli Lagrène", "Les Yeux Noirs", None);
        for credits in [&trio[..], &trio[..1]] {
            let live = disambiguated(row(credits), note);
            assert!(pick(&song, std::slice::from_ref(&live)).is_err());
            assert!(lead(&song, &[live], "musicbrainz", &[]).is_none());
        }
        assert!(lead(&song, &[row(&trio)], "musicbrainz", &[]).is_none());
        for (note, adopted) in [("live", false), ("demo", false), ("album version", true)] {
            let found = pick(&song, &[disambiguated(row(&trio[..1]), note)]);
            assert_eq!(found.is_ok(), adopted, "{note}");
        }
        let live = radio("Biréli Lagrène", "Les Yeux Noirs (Live)", None);
        let mut titled = disambiguated(row(&trio[..1]), "live");
        titled.title = "Les yeux noirs (Live)".into();
        assert!(pick(&live, &[titled]).is_ok());
        // Deezer repeats the title's own bracket in its version field.
        let remaster = radio("David Bowie", "Fashion (2017 Remaster)", None);
        let same = deezer(
            "1",
            "David Bowie",
            "Fashion (2017 Remaster)",
            "A",
            290.0,
            "USJT11700047",
        );
        let same = disambiguated(same, "(2017 Remaster)");
        assert!(pick_from(&remaster, &[same], "deezer").is_ok());
    }

    #[test]
    fn user_entered_names_and_known_lengths_are_not_replaced() {
        let row = musicbrainz(
            "a",
            &["Mogwai", "Iggy Pop"],
            "Underground",
            "Underground",
            305.0,
        );
        let song = radio("Mogwai", "Underground (feat. Iggy Pop)", None);
        let mut edited = song.clone();
        edited.provenance = json!({"manualFields":{"title":true}});
        let mut timed = song;
        timed.duration_seconds = Some(305.0);
        for song in [edited, timed] {
            assert!(pick_playback_lead(&song, std::slice::from_ref(&row), "musicbrainz").is_none());
        }
    }

    #[test]
    fn musicbrainz_is_asked_for_the_plain_title_but_a_remix_keeps_its_name() {
        for (title, query) in [
            ("Underground (feat. Iggy Pop)", "Underground"),
            ("Fashion (2017 Remastered Version)", "Fashion"),
            (
                "Walking on a Dream (Kaskade Remix)",
                "Walking on a Dream (Kaskade Remix)",
            ),
            ("Song (Live)", "Song (Live)"),
            ("Les Yeux Noirs", "Les Yeux Noirs"),
        ] {
            assert_eq!(musicbrainz_title(title), query);
        }
    }
}
