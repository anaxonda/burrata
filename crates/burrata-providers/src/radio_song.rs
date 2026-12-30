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
    recording_identity::{
        self, another_isrc, known_isrcs, parse_recording_text, search_fold, AnnotationKind,
    },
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
    let wanted_album = radio
        .album
        .as_deref()
        .is_some_and(|album| !normalize(album).is_empty());
    let (mut matches, other_versions): (Vec<&Track>, Vec<&Track>) = rows
        .iter()
        .filter(|row| {
            same_song(radio, row, provider)
                && !another_isrc(radio, row)
                && match (radio.duration_seconds, row.duration_seconds) {
                    (Some(a), Some(b)) => (a - b).abs() <= 3.0,
                    _ => true,
                }
        })
        .partition(|row| version_is_explained(radio, row));
    if radio.isrc.is_some() {
        let exact: Vec<&Track> = matches
            .iter()
            .copied()
            .filter(|row| StationEvidence::of(radio, row).isrc)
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
        if wanted_album {
            let same: Vec<&Track> = distinct
                .iter()
                .copied()
                .filter(|row| StationEvidence::of(radio, row).album)
                .collect();
            if same.len() == 1 {
                distinct = same;
            }
        }
    }
    match distinct.as_slice() {
        [one] if !outranks_other_versions(radio, one, &other_versions) => {
            Err(SEVERAL_MATCHES.into())
        }
        [one] => Ok((*one).clone()),
        [] if !other_versions
            .iter()
            .any(|row| StationEvidence::of(radio, row).any()) =>
        {
            Err(NO_MATCH.into())
        }
        _ => Err(SEVERAL_MATCHES.into()),
    }
}

/// A verified row of `provider` with the station's artist and title.
fn same_song(radio: &Track, row: &Track, provider: &str) -> bool {
    row.provider == provider
        && row.provenance["catalog"]["verified"] == true
        && normalize(&row.title) == normalize(&radio.title)
        && credit_names(row).contains(&normalize(&radio.artist))
}

/// All release titles of a MusicBrainz row during one lookup: its album is only the first of them.
const RELEASES: &str = "radioReleaseTitles";

/// A search result's track with the titles of every release it is on.
fn with_releases(result: &crate::discovery::DiscoveryResult) -> Option<Track> {
    let mut row = result.track.clone()?;
    let titles: Vec<&str> = result.data["releases"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|release| release["title"].as_str())
        .collect();
    if !titles.is_empty() && row.provenance.is_object() {
        row.provenance[RELEASES] = json!(titles);
    }
    Some(row)
}

/// What the station said beyond artist and title that a catalog row agrees with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct StationEvidence {
    isrc: bool,
    album: bool,
}

impl StationEvidence {
    fn of(radio: &Track, row: &Track) -> Self {
        let wanted = radio.album.as_deref().map(normalize).unwrap_or_default();
        let releases = row.provenance[RELEASES].as_array().into_iter().flatten();
        let mut albums = releases
            .filter_map(Value::as_str)
            .chain(row.album.as_deref());
        Self {
            isrc: radio
                .isrc
                .as_deref()
                .and_then(recording_identity::normalize_isrc)
                .is_some_and(|isrc| known_isrcs(row).contains(&isrc)),
            album: !wanted.is_empty() && albums.any(|album| normalize(album) == wanted),
        }
    }

    fn any(self) -> bool {
        self.isrc || self.album
    }
}

/// The station named an album or an ISRC, so a recording can be checked against it.
fn station_has_evidence(radio: &Track) -> bool {
    radio.isrc.is_some()
        || radio
            .album
            .as_deref()
            .is_some_and(|album| !normalize(album).is_empty())
}

/// The note says outright that this is another performance or a reworked one. "original", "stereo",
/// "mono", "mix" or a year alone may describe the very recording the station played.
fn another_performance(note: &str) -> bool {
    let note = normalize(note);
    let said = |word: &str| format!(" {note} ").contains(&format!(" {word} "));
    [
        "live",
        "concert",
        "acoustic",
        "unplugged",
        "demo",
        "rehearsal",
        "session",
        "sessions",
        "re recorded",
        "re recording",
        "rerecorded",
        "rerecording",
        "new recording",
        "remix",
        "remixed",
        "dub",
        "instrumental",
        "karaoke",
        "acapella",
        "acappella",
        "a cappella",
        "a capella",
        "cover",
        "sped up",
        "slowed",
    ]
    .iter()
    .any(|word| said(word))
}

/// Other recordings of the same song were left out because of their version note. A saved song is
/// merged into `row`, so it has to agree with what the station said, and none of the others may
/// agree better. Without such evidence every note has to name another performance ("live, 2002"):
/// "original 1985 recording" may well be the song itself.
fn outranks_other_versions(radio: &Track, row: &Track, others: &[&Track]) -> bool {
    let own = StationEvidence::of(radio, row);
    if !others.is_empty() && station_has_evidence(radio) && !own.any() {
        return false;
    }
    others.iter().all(|other| {
        let theirs = StationEvidence::of(radio, other);
        let another_performance = other.version.as_deref().is_some_and(another_performance);
        let better = own.isrc && !theirs.isrc || own.album && !theirs.album;
        let worse = theirs.isrc && !own.isrc || theirs.album && !own.album;
        !worse && (better || another_performance)
    })
}

/// The catalog recording with a link back to the radio observation.
pub fn link_back(radio: &Track, mut catalog: Track) -> Track {
    if catalog.album.is_none() {
        catalog.album = radio.album.clone();
    }
    if !catalog.provenance.is_object() {
        catalog.provenance = json!({});
    }
    if let Some(provenance) = catalog.provenance.as_object_mut() {
        provenance.remove(RELEASES);
    }
    catalog.provenance["radioObservation"] = json!({
        "trackId": radio.id,
        "stationId": radio.provenance["radioStationId"],
        "stationName": radio.provenance["radioStationName"],
        "observedAt": radio.provenance["radioObservedAt"],
        "confidence": radio.provenance["radioMetadataConfidence"],
    });
    if let Some(code) = radio
        .isrc
        .as_deref()
        .and_then(recording_identity::normalize_isrc)
    {
        catalog.provenance["radioObservation"]["isrcByTrackId"][radio.id.as_str()] = json!(code);
    } else {
        // Keep the station's release even if the catalog lists a reissue.
        catalog.provenance["radioObservation"]["uncodedByTrackId"][radio.id.as_str()] = json!([{
            "album": radio.album.as_ref().or(catalog.album.as_ref()),
            "seconds": radio.duration_seconds.or(catalog.duration_seconds),
        }]);
    }
    catalog
}

/// Marks a request whose length (and spelling) came from a catalog lead. It lives only in the
/// playback request: never saved, and it caps every match at Probable.
pub const LEAD_KEY: &str = "playbackRadioLead";
/// Raise when the lead rules change, so songs refused under the old rules are prepared again.
pub const LEAD_RULES_VERSION: u32 = 2;

pub fn is_playback_lead(track: &Track) -> bool {
    track.provenance[LEAD_KEY].is_object()
}

/// Marks a source that may be played but was never proven to be the song: found through a radio
/// lead or by names alone.
pub const PLAYBACK_ONLY_KEY: &str = "playbackOnly";

/// Keeps such a source from being saved as the song's verified source.
pub fn mark_unverified(candidate: &mut Candidate) {
    let metadata = candidate.source_metadata.get_or_insert_with(|| json!({}));
    if !metadata.is_object() {
        *metadata = json!({});
    }
    metadata[PLAYBACK_ONLY_KEY] = json!(true);
}

pub fn is_playback_only(candidate: &Candidate) -> bool {
    candidate
        .source_metadata
        .as_ref()
        .is_some_and(|metadata| metadata[PLAYBACK_ONLY_KEY] == true)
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
/// `act` is a longer name of the station's artist that [`named_after_artist`] confirmed; it also
/// needs the station's own album.
fn matching_artist(
    radio: &Track,
    row: &Track,
    names: &[String],
    act: Option<&str>,
    require_guests: bool,
) -> Option<String> {
    let mut names = names.to_vec();
    for guest in TitleFacts::read(&row.title, row.version.as_deref())?.guests {
        if credited(&guest, &names, search_fold).is_none() {
            names.push(guest);
        }
    }
    let main = credited(&radio.artist, &names, search_fold).or_else(|| {
        let act = search_fold(act?);
        (!act.is_empty() && same_album(radio, row) && search_fold(names.first()?) == act)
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

/// The one longer act name ("X Gipsy Project" for "X") among the rows of the station's album.
/// It may be a tribute band, so it counts only after [`named_after_artist`].
fn longer_act_name(radio: &Track, rows: &[Track]) -> Option<String> {
    let wanted = format!("{} ", search_fold(&radio.artist));
    let title = TitleFacts::read(&radio.title, radio.version.as_deref())?.base;
    let mut acts = rows
        .iter()
        .filter(|row| {
            same_album(radio, row)
                && TitleFacts::read(&row.title, row.version.as_deref())
                    .is_some_and(|facts| facts.base == title)
        })
        .filter_map(|row| row_names(row).into_iter().next())
        .filter(|name| wanted.len() > 1 && search_fold(name).starts_with(&wanted));
    let act = acts.next()?;
    acts.all(|other| search_fold(&other) == search_fold(&act))
        .then_some(act)
}

/// The id of the only MusicBrainz artist called exactly `act`.
fn act_id(act: &str, search: &Value) -> Option<String> {
    let hits = search["artists"].as_array()?;
    if search["count"].as_u64()? > hits.len() as u64 {
        return None;
    }
    let mut owners = hits.iter().filter(|hit| {
        hit["name"]
            .as_str()
            .is_some_and(|name| search_fold(name) == search_fold(act))
    });
    let id = owners.next()?["id"].as_str()?;
    (owners.next().is_none() && uuid::Uuid::parse_str(id).is_ok()).then(|| id.to_owned())
}

/// MusicBrainz lists the station's artist as the member the act is named after. A tribute act
/// shares the name but has no such member.
fn eponymous_member(artist: &str, id: &str, page: &Value) -> bool {
    page["id"].as_str() == Some(id)
        && page["relations"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|relation| {
                relation["type"] == "member of band"
                    && relation["direction"] == "backward"
                    && relation["attributes"]
                        .as_array()
                        .is_some_and(|marks| marks.iter().any(|mark| mark == "eponymous"))
                    && relation["artist"]["name"]
                        .as_str()
                        .is_some_and(|name| search_fold(name) == search_fold(artist))
            })
}

const ACTS: &str = "radio-song.named-after-artist.v1";

/// Whether `act` is really the artist's own group, by its MusicBrainz membership.
async fn named_after_artist(store: &Store, artist: &str, act: &str, limit: Duration) -> bool {
    let key = format!("{}\n{}", search_fold(artist), search_fold(act));
    if let Some(known) = store.get_provider_cache(ACTS, &key).ok().flatten() {
        return known == json!(true);
    }
    let looked_up = tokio::time::timeout(limit, async {
        use crate::artist_alias_discovery::fetch;
        const ARTISTS: &str = "https://musicbrainz.org/ws/2/artist/";
        let query = [
            (
                "query",
                format!("artist:\"{}\"", act.replace(['"', '\\'], " ")),
            ),
            ("fmt", "json".into()),
            ("limit", "25".into()),
        ];
        let Some(id) = act_id(act, &fetch(ARTISTS, &query).await?) else {
            return Ok::<_, String>(false);
        };
        let query = [("inc", "artist-rels".into()), ("fmt", "json".into())];
        let page = fetch(&format!("{ARTISTS}{id}"), &query).await?;
        Ok(eponymous_member(artist, &id, &page))
    })
    .await;
    // An outage is no answer and is asked again next time.
    let Ok(Ok(confirmed)) = looked_up else {
        return false;
    };
    let _ = store.set_provider_cache(ACTS, &key, &json!(confirmed), 30 * 24 * 60 * 60);
    confirmed
}

/// The one catalog row that can lend a saved radio song its length for a single playback. Looser than
/// [`pick_from`] in spelling only; the result is never adopted as the song's identity. Deezer's
/// search rows do not list guests, so the caller must confirm those with [`lead_request`].
fn pick_playback_lead<'a>(
    radio: &Track,
    rows: &'a [Track],
    provider: &str,
    act: Option<&str>,
) -> Option<&'a Track> {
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
            && !another_isrc(radio, row)
            && (!station_album || same_album(radio, row))
            && matching_artist(radio, row, &row_names(row), act, provider != "deezer").is_some()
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
fn lead_request(radio: &Track, row: &Track, names: &[String], act: Option<&str>) -> Option<Track> {
    let artist = matching_artist(radio, row, names, act, true)?;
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
fn deezer_performers(radio: &Track, row: &Track, body: &Value) -> Option<Vec<String>> {
    let mut page = row.clone();
    page.isrc = body["isrc"].as_str().map(str::to_owned).or(page.isrc);
    if body["id"].as_u64()?.to_string() != row.provider_id
        || another_isrc(radio, &page)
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
    let station_isrc_known = isrc_is_listed(radio, &pages);
    for (provider, rows) in &pages {
        let mut act = None;
        let mut found = pick_playback_lead(radio, rows, provider, None);
        if found.is_none() {
            // Ask about the longer name only when it would complete a lead.
            act = longer_act_name(radio, rows)
                .filter(|act| pick_playback_lead(radio, rows, provider, Some(act)).is_some());
            if let Some(name) = act.as_deref() {
                if named_after_artist(store, &radio.artist, name, source_timeout).await {
                    found = pick_playback_lead(radio, rows, provider, Some(name));
                }
            }
        }
        let Some(row) = found else {
            continue;
        };
        if station_isrc_known && !StationEvidence::of(radio, row).isrc {
            continue;
        }
        let names = if *provider == "deezer" {
            let deadline = tokio::time::Instant::now() + source_timeout;
            let path = format!("/track/{}", row.provider_id);
            let page = crate::isrc_crosswalk::fetch_path(&path, &[], deadline).await;
            page.ok()
                .and_then(|body| deezer_performers(radio, row, &body))
        } else {
            Some(row_names(row))
        };
        if let Some(request) =
            names.and_then(|names| lead_request(radio, row, &names, act.as_deref()))
        {
            return Some(request);
        }
    }
    None
}

/// A catalog listed the station's own ISRC for this song: a row without that ISRC is not it.
fn isrc_is_listed(radio: &Track, pages: &[(&'static str, Vec<Track>)]) -> bool {
    let title = |track: &Track| search_fold(&parse_recording_text(&track.title).base_title);
    let wanted = title(radio);
    pages
        .iter()
        .flat_map(|(_, rows)| rows)
        .any(|row| title(row) == wanted && StationEvidence::of(radio, row).isrc)
}

/// The answers of the catalogs asked so far. A later one may not hide what an earlier one left open.
#[derive(Default)]
pub struct CatalogAnswers {
    reason: Option<String>,
    /// What the recordings between which an earlier catalog could not decide agree with.
    open: Option<StationEvidence>,
}

impl CatalogAnswers {
    /// [`pick_from`] for the next catalog. After a catalog with several recordings, this answer has
    /// to agree with the station at least as well as the best of those did.
    pub fn next(&mut self, radio: &Track, rows: &[Track], provider: &str) -> Option<Track> {
        let settled = |row: &Track| {
            let own = StationEvidence::of(radio, row);
            self.open
                .is_none_or(|open| own.isrc || own.album && !open.isrc)
        };
        let reason = match pick_from(radio, rows, provider) {
            Ok(row) if settled(&row) => return Some(row),
            Ok(_) => SEVERAL_MATCHES.to_owned(),
            Err(reason) => reason,
        };
        if reason == SEVERAL_MATCHES {
            let open = self.open.get_or_insert_with(StationEvidence::default);
            for row in rows.iter().filter(|row| same_song(radio, row, provider)) {
                let evidence = StationEvidence::of(radio, row);
                open.isrc |= evidence.isrc;
                open.album |= evidence.album;
            }
        }
        // A catalog without the song does not settle which of several recordings it is.
        if self.reason.as_deref() != Some(SEVERAL_MATCHES) {
            self.reason = Some(reason);
        }
        None
    }

    /// [`Self::next`], kept in the catalog as the song's recording. A search row may lack the ISRC
    /// that its saved recording has, so every listing of that recording has to agree with the
    /// station as well. Rows for which one does not are taken out of `rows`: they may not lend their length either.
    pub fn adopt(
        &mut self,
        store: &Store,
        radio: &Track,
        rows: &mut Vec<Track>,
        provider: &str,
    ) -> Option<Resolution> {
        let contradicted = |row: &Track| {
            store
                .recording_has_another_isrc(radio, &row.id)
                .unwrap_or(true)
        };
        rows.retain(|row| !contradicted(row));
        let linked = link_back(radio, self.next(radio, rows, provider)?);
        Some(match store.cache_track(&linked) {
            Ok(saved) if contradicted(&saved) => Resolution::Unresolved(NO_MATCH.into()),
            Ok(saved) => Resolution::Resolved(Box::new(saved)),
            Err(error) => Resolution::Unresolved(error),
        })
    }

    pub fn reason(&self) -> &str {
        self.reason.as_deref().unwrap_or(NO_MATCH)
    }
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
        #[cfg(feature = "test-support")]
        if let Ok(Some(rows)) = store.get_provider_cache("test-radio-musicbrainz", &radio.id) {
            let mut rows: Vec<Track> = serde_json::from_value(rows).unwrap();
            let mut answers = CatalogAnswers::default();
            return answers
                .adopt(store, radio, &mut rows, "musicbrainz")
                .unwrap_or_else(|| Resolution::Unresolved(answers.reason().into()));
        }
        return Resolution::Unresolved("Radio song resolution is turned off".into());
    }
    if radio.artist.trim().is_empty() || radio.title.trim().is_empty() {
        return Resolution::Unresolved("The station gave no artist or title".into());
    }
    let mut answers = CatalogAnswers::default();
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
        let mut rows: Vec<Track> = pages
            .iter()
            .flat_map(|p| p.results.iter().filter_map(with_releases))
            .collect();
        if rows.is_empty() && pages.iter().any(|p| !p.warnings.is_empty()) {
            unreachable = true;
            continue;
        }
        if let Some(answer) = answers.adopt(store, radio, &mut rows, source) {
            return answer;
        }
        seen.push((source, rows));
    }
    // "No match" and "several" are only answers once every catalog was asked.
    if unreachable {
        return Resolution::Unresolved("The catalog could not be reached".into());
    }
    Resolution::Unresolved(answers.reason().to_owned())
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
        lead_for_act(radio, rows, provider, deezer, None)
    }

    fn lead_for_act(
        radio: &Track,
        rows: &[Track],
        provider: &str,
        deezer: &[&str],
        act: Option<&str>,
    ) -> Option<Track> {
        let row = pick_playback_lead(radio, rows, provider, act)?;
        let names = if provider == "deezer" {
            deezer.iter().map(|name| (*name).to_owned()).collect()
        } else {
            row_names(row)
        };
        lead_request(radio, row, &names, act)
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
        assert_eq!(
            deezer_performers(&song, &row, &page(7, 218)).unwrap().len(),
            2
        );
        assert!(deezer_performers(&song, &row, &page(8, 218)).is_none());
        assert!(deezer_performers(&song, &row, &page(7, 300)).is_none());
        // Two recordings with different codes are not one answer.
        let other = deezer(
            "8",
            "Marina Herlop",
            "Vas volant",
            "Vas volant",
            218.0,
            "DEG932603634",
        );
        assert!(pick_playback_lead(&song, &[row, other], "deezer", None).is_none());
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
    fn a_longer_act_name_needs_its_eponymous_member_and_the_stations_album() {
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
        // The name alone gives no lead; MusicBrainz's membership does.
        assert!(lead(&song, &rows, "deezer", &[act]).is_none());
        assert_eq!(longer_act_name(&song, &rows).as_deref(), Some(act));
        let request = lead_for_act(&song, &rows, "deezer", &[act], Some(act)).unwrap();
        assert_eq!(request.artist, act);
        assert_eq!(request.duration_seconds, Some(174.0));
        for other in [None, Some("Another Album")] {
            let song = radio("Bireli Lagrene", "Les Yeux Noirs", other);
            assert_eq!(longer_act_name(&song, &rows), None);
            for act in [None, Some(act)] {
                let found = lead_for_act(&song, &rows, "deezer", &["x"], act);
                assert!(found.is_none(), "{other:?}");
            }
        }
        for artist in [
            "Django Reinhardt",
            "The Rosenberg Trio",
            "Bireli Lagrenette",
        ] {
            let row = deezer("3", artist, "Les yeux noirs", album, 174.0, "FR14F0200590");
            let rows = [row];
            assert_eq!(longer_act_name(&song, &rows), None);
            assert!(
                lead_for_act(&song, &rows, "deezer", &[artist], Some(act)).is_none(),
                "{artist}"
            );
        }
        // As MusicBrainz answers for this act.
        let id = "10446d8f-638f-4f53-920d-35b6eb7569b0";
        let hit = json!({"id":id,"name":act});
        let found =
            |hits: Vec<Value>, count: usize| act_id(act, &json!({"count":count,"artists":hits}));
        assert_eq!(found(vec![hit.clone()], 1).as_deref(), Some(id));
        assert_eq!(found(vec![hit.clone()], 30), None);
        assert_eq!(found(vec![hit.clone(), hit], 2), None);
        let page = |name: &str, kind: &str, marks: Value| {
            json!({"id":id,"relations":[{"type":kind,"direction":"backward",
                "attributes":marks,"artist":{"name":name}}]})
        };
        let own = json!(["eponymous", "guitar", "original"]);
        let member = "member of band";
        let is_own = |page: &Value| eponymous_member("Bireli Lagrene", id, page);
        assert!(is_own(&page("Biréli Lagrène", member, own.clone())));
        assert!(!is_own(&page("Diego Imbert", member, own.clone())));
        assert!(!is_own(&page("Biréli Lagrène", member, json!(["guitar"]))));
        assert!(!is_own(&page("Biréli Lagrène", "tribute", own)));
        assert!(!is_own(&json!({"id":id,"relations":[]})));
    }

    #[test]
    fn a_tribute_or_karaoke_act_gives_no_lead_in_either_catalog() {
        let album = "Greatest Hits";
        let song = radio("Queen", "Somebody to Love", Some(album));
        for act in [
            "Queen Tribute Band",
            "Queen Karaoke",
            "Queen Latifah",
            "Queen Tribute Band feat. Someone",
        ] {
            let rows = [musicbrainz("q", &[act], "Somebody to Love", album, 296.0)];
            assert!(lead(&song, &rows, "musicbrainz", &[]).is_none(), "{act}");
            assert!(pick(&song, &rows).is_err(), "{act}");
            let row = deezer("9", act, "Somebody to Love", album, 296.0, "GBUM71029604");
            let rows = [row];
            assert!(lead(&song, &rows, "deezer", &[act]).is_none(), "{act}");
            assert!(pick_from(&song, &rows, "deezer").is_err(), "{act}");
        }
        // MusicBrainz knows the band, and nobody called Queen is a member of it.
        let id = "10446d8f-638f-4f53-920d-35b6eb7569b0";
        let page = json!({"id":id,"relations":[
            {"type":"member of band","direction":"backward","attributes":["lead vocals"],
                "artist":{"name":"Someone"}},
            {"type":"tribute","direction":"forward","attributes":[],"artist":{"name":"Queen"}}]});
        assert!(!eponymous_member("Queen", id, &page));
    }

    #[test]
    fn a_left_out_version_with_better_evidence_keeps_the_song_ambiguous() {
        let song = radio("The Band", "The Song", Some("First Album"));
        let row = |id: &str, album: &str| musicbrainz(id, &["The Band"], "The Song", album, 200.0);
        let original = disambiguated(row("old", "First Album"), "original 1985 recording");
        let later = row("new", "Second Album");
        let several = Err(SEVERAL_MATCHES.to_owned());
        let pick_id = |song: &Track, rows: &[Track]| pick(song, rows).map(|t| t.provider_id);
        assert_eq!(pick_id(&song, &[original.clone(), later.clone()]), several);
        // Without an album the note does not say which of the two was played either.
        let bare = radio("The Band", "The Song", None);
        assert_eq!(pick_id(&bare, &[original.clone(), later.clone()]), several);
        // The survivor has to be on the station's album, also when the note names a performance.
        let live = disambiguated(row("live", "Live Album"), "live, 1990-05-01");
        assert_eq!(pick_id(&song, &[live.clone(), later.clone()]), several);
        let on_album = row("album", "First Album");
        let rows = [live.clone(), on_album.clone()];
        assert_eq!(pick_id(&song, &rows), Ok("album".into()));
        assert_eq!(pick_id(&bare, &rows), Ok("album".into()));
        let rows = [original.clone(), on_album.clone()];
        assert_eq!(pick_id(&song, &rows), several, "both are on the album");
        // The album may be any release of the recording, not only the one shown.
        let mut reissued = later.clone();
        reissued.provenance[RELEASES] = json!(["Second Album", "First Album"]);
        assert_eq!(
            pick_id(&song, &[live.clone(), reissued.clone()]),
            Ok("new".into())
        );
        let linked = link_back(&song, reissued.clone());
        assert!(linked.provenance.get(RELEASES).is_none());
        reissued.version = original.version.clone();
        assert_eq!(pick_id(&song, &[reissued, later.clone()]), several);
        // Alone it is no match, but the next catalog still has to agree with the album.
        assert_eq!(pick_id(&song, &[original.clone()]), several);
        assert_eq!(pick_id(&bare, &[live.clone()]), Err(NO_MATCH.into()));
        // An identifier only the left-out row has.
        let mut coded = song.clone();
        coded.isrc = Some("GBAAA8500001".into());
        let mut exact = live.clone();
        exact.isrc = coded.isrc.clone();
        let coded_rows = [exact, on_album];
        assert_eq!(pick_id(&coded, &coded_rows), several);
        // The next catalog may not settle it with a recording from another album.
        let second = |album| {
            [deezer(
                "5",
                "The Band",
                "The Song",
                album,
                200.0,
                "GBAAA0500001",
            )]
        };
        let first_rows = [live.clone(), later.clone()];
        let after = |song: &Track, first: &[Track], rows: &[Track]| {
            let mut answers = CatalogAnswers::default();
            assert!(answers.next(song, first, "musicbrainz").is_none());
            let found = answers.next(song, rows, "deezer").map(|t| t.provider_id);
            assert!(found.is_some() || answers.reason() == SEVERAL_MATCHES);
            found
        };
        assert_eq!(after(&song, &first_rows, &second("Second Album")), None);
        let settled = after(&song, &first_rows, &second("First Album"));
        assert_eq!(settled.as_deref(), Some("5"));
        // Nor when the station gave nothing to check it against.
        let bare_rows = [original.clone(), later.clone()];
        assert_eq!(after(&bare, &bare_rows, &second("First Album")), None);
        // The station's ISRC stays open until a row with that ISRC answers.
        assert_eq!(after(&coded, &coded_rows, &second("First Album")), None);
        let mut uncoded = second("First Album");
        uncoded[0].isrc = None;
        assert_eq!(after(&coded, &coded_rows, &uncoded), None);
        let mut right = second("First Album");
        right[0].isrc = Some("GB-AAA-85-00001".into());
        assert_eq!(
            after(&coded, &coded_rows, &right).as_deref(),
            Some("5"),
            "one code in another notation"
        );
    }

    #[test]
    fn a_row_with_another_isrc_is_never_used() {
        let mut song = radio("The Band", "The Song", Some("First Album"));
        song.isrc = Some("GBAAA8500001".into());
        let other = "GBAAA0500001";
        for provider in ["musicbrainz", "deezer"] {
            let row = |id: &str, isrc: Option<&str>| {
                let mut row = deezer(id, "The Band", "The Song", "First Album", 200.0, other);
                row.provider = provider.into();
                row.isrc = isrc.map(str::to_owned);
                row
            };
            let names = &["The Band"][..];
            let wrong = [row("1", Some(other))];
            assert_eq!(
                pick_from(&song, &wrong, provider),
                Err(NO_MATCH.to_owned()),
                "{provider}"
            );
            assert!(lead(&song, &wrong, provider, names).is_none());
            let mut listed = [row("2", None)];
            listed[0].provenance["catalog"]["isrcs"] = json!([other]);
            assert!(pick_from(&song, &listed, provider).is_err());
            assert!(lead(&song, &listed, provider, names).is_none());
            listed[0].provenance["catalog"]["isrcs"] = json!([other, "GBAAA8500001"]);
            assert!(pick_from(&song, &listed, provider).is_ok());
            for isrc in [None, Some("GBAAA8500001")] {
                let rows = [row("3", isrc)];
                assert!(pick_from(&song, &rows, provider).is_ok());
                assert!(lead(&song, &rows, provider, names).is_some());
            }
        }
        // Deezer names the ISRC on the track's own page.
        let mut row = deezer("7", "The Band", "The Song", "First Album", 200.0, other);
        row.isrc = None;
        let page = |isrc: &str| json!({"id":7,"duration":200,"isrc":isrc,"contributors":[{"name":"The Band"}]});
        assert!(deezer_performers(&song, &row, &page("GBAAA8500001")).is_some());
        assert!(deezer_performers(&song, &row, &page(other)).is_none());
        // One catalog lists the station's ISRC for a live row: a lead without it is not the song.
        let mut live = musicbrainz("l", &["The Band"], "The Song", "Live Album", 210.0);
        live.isrc = song.isrc.clone();
        assert!(isrc_is_listed(
            &song,
            &[("musicbrainz", vec![live.clone()])]
        ));
        live.title = "Another Song".into();
        assert!(!isrc_is_listed(&song, &[("musicbrainz", vec![live])]));
    }

    #[test]
    fn a_saved_isrc_missing_from_the_search_row_still_refuses_it() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("isrc.sqlite");
        let mut song = radio("The Band", "The Song", Some("First Album"));
        song.isrc = Some("GBAAA8500001".into());
        let listed = deezer(
            "7",
            "The Band",
            "The Song",
            "First Album",
            200.0,
            "GBAAA0500001",
        );
        let mut found = listed.clone();
        found.isrc = None;
        crate::test_support::open_store(&path)
            .unwrap()
            .cache_track(&listed)
            .unwrap();
        for _ in 0..2 {
            let store = crate::test_support::open_store(&path).unwrap();
            let mut rows = vec![found.clone()];
            // The row alone looks right.
            assert!(pick_from(&song, &rows, "deezer").is_ok());
            assert!(lead(&song, &rows, "deezer", &["The Band"]).is_some());
            let mut answers = CatalogAnswers::default();
            assert!(answers.adopt(&store, &song, &mut rows, "deezer").is_none());
            assert_eq!(answers.reason(), NO_MATCH);
            // Playback may not borrow its length either.
            assert!(rows.is_empty());
        }
        // The found listing has no code, but another listing of its recording has the wrong one.
        let mut alias = found.clone();
        (alias.id, alias.provider_id) = ("deezer:70".into(), "70".into());
        let store = crate::test_support::open_store(&path).unwrap();
        store.cache_track(&alias).unwrap();
        store
            .merge_recording_automatically(&listed.id, &alias.id)
            .unwrap();
        drop(store);
        for _ in 0..2 {
            let store = crate::test_support::open_store(&path).unwrap();
            assert_eq!(store.get_track(&alias.id).unwrap().unwrap().isrc, None);
            let mut rows = vec![alias.clone()];
            assert!(lead(&song, &rows, "deezer", &["The Band"]).is_some());
            let mut answers = CatalogAnswers::default();
            assert!(answers.adopt(&store, &song, &mut rows, "deezer").is_none());
            assert!(rows.is_empty(), "no playback lead");
        }
        // A listing with the station's ISRC, and one without any, are adopted.
        let store = crate::test_support::open_store(&path).unwrap();
        let mut right = found.clone();
        (right.id, right.provider_id) = ("deezer:8".into(), "8".into());
        let mut other = right.clone();
        other.isrc = song.isrc.clone();
        store.cache_track(&other).unwrap();
        let mut unknown = found;
        (unknown.id, unknown.provider_id) = ("deezer:9".into(), "9".into());
        for row in [right, unknown] {
            let answer =
                CatalogAnswers::default().adopt(&store, &song, &mut vec![row.clone()], "deezer");
            let Some(Resolution::Resolved(saved)) = answer else {
                panic!("{answer:?}");
            };
            assert_eq!(saved.id, row.id);
        }
    }

    #[test]
    fn a_word_about_the_sound_is_not_another_performance() {
        let song = radio("The Band", "The Song", None);
        let row = |id: &str| musicbrainz(id, &["The Band"], "The Song", "An Album", 200.0);
        for (note, another) in [
            ("original stereo mix", false),
            ("original mono version", false),
            ("stereo", false),
            ("mono", false),
            ("mix", false),
            ("2011 mix", false),
            ("original 1985 recording", false),
            ("live, 1990-05-01", true),
            ("BBC session", true),
            ("re-recorded", true),
            ("Someone remix", true),
            ("instrumental", true),
            ("demo", true),
        ] {
            assert_eq!(another_performance(note), another, "{note}");
            let rows = [disambiguated(row("noted"), note), row("plain")];
            let found = pick(&song, &rows).map(|t| t.provider_id);
            let expected = if another {
                Ok("plain".to_owned())
            } else {
                Err(SEVERAL_MATCHES.to_owned())
            };
            assert_eq!(found, expected, "{note}");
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
            assert!(
                pick_playback_lead(&song, std::slice::from_ref(&row), "musicbrainz", None)
                    .is_none()
            );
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
