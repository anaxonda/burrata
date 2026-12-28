//! User imports preserve uncertainty: text names do not prove catalog identity.
use crate::models::Track;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

pub fn parse(text: &str, kind: &str) -> Result<Vec<Track>, String> {
    if text.len() > 2 * 1024 * 1024 {
        return Err("Imports are limited to 2 MB".into());
    }
    let text = text.trim_start_matches('\u{feff}');
    match kind {
        "csv" => csv_tracks(text),
        "tracklist" => tracklist(text),
        "m3u" | "m3u8" => m3u_tracks(text),
        _ => Err(
            "Use CSV, M3U, M3U8, or artist - title tracklist imports; chart URLs belong in Charts"
                .into(),
        ),
    }
}
/// M3U entries can contain local paths and network URLs. Import only the
/// human-readable EXTINF metadata; entry locations never become track fields.
fn m3u_tracks(text: &str) -> Result<Vec<Track>, String> {
    if crate::portable_playlist::is_portable_playlist(text) {
        let parsed = crate::portable_playlist::parse(text).map_err(|error| error.to_string())?;
        return Ok(parsed
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let mut track = entry.track.to_track();
                track.provenance["importFormat"] = serde_json::json!("burrata-m3u-v1");
                track.provenance["playlistPosition"] = serde_json::json!(index + 1);
                track
            })
            .collect());
    }
    let mut tracks = Vec::new();
    let mut entry_number = 0usize;
    for (line_no, raw) in text.lines().enumerate() {
        let line = raw.trim().trim_start_matches('\u{feff}');
        if !line.starts_with("#EXTINF:") {
            continue;
        }
        entry_number += 1;
        let info = line
            .split_once(',')
            .map(|(_, value)| value.trim())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| format!("Line {}: EXTINF entry has no track name", line_no + 1))?;
        let parts = info
            .split_once(" - ")
            .or_else(|| info.split_once(" — "))
            .or_else(|| info.split_once(" – "))
            .ok_or_else(|| format!("Line {}: EXTINF name must use Artist - Title", line_no + 1))?;
        let (title, version) = split_version(parts.1);
        let mut track = make_track(parts.0, &title, version)
            .map_err(|e| format!("Line {}: {e}", line_no + 1))?;
        track.provenance["importFormat"] = serde_json::json!("m3u");
        track.provenance["playlistPosition"] = serde_json::json!(entry_number);
        tracks.push(track);
        if tracks.len() > 10000 {
            return Err("Import is limited to 10,000 tracks".into());
        }
    }
    if tracks.is_empty() {
        return Err("M3U playlist contains no EXTINF track metadata".into());
    }
    Ok(tracks)
}
fn names_hash(names: [String; 3]) -> String {
    format!("{:x}", Sha256::digest(names.join("\n").as_bytes()))
}

fn known_duration(track: &Track) -> Option<f64> {
    track
        .duration_seconds
        .filter(|value| value.is_finite() && *value > 0.0)
}

fn recording_code(track: &Track) -> Option<String> {
    crate::recording_identity::normalize_isrc(track.isrc.as_deref()?)
}

/// What tells recordings of one name apart.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RecordingEvidence {
    pub code: Option<String>,
    pub seconds: Option<f64>,
}

impl RecordingEvidence {
    pub fn of(track: &Track) -> Self {
        Self {
            code: recording_code(track),
            seconds: known_duration(track),
        }
    }

    /// Not the same recording: another code, or a clearly different length. One code is
    /// sometimes used for two recordings.
    pub fn contradicts(&self, other: &Self) -> bool {
        if let (Some(left), Some(right)) = (&self.code, &other.code) {
            if left != right {
                return true;
            }
        }
        self.seconds
            .zip(other.seconds)
            .is_some_and(|(left, right)| (left - right).abs() > 5.0_f64.max(left.max(right) * 0.02))
    }

    /// The same recording by its code, and nothing against it.
    pub fn is_same(&self, other: &Self) -> bool {
        self.code.is_some()
            && self.code == other.code
            && self
                .seconds
                .zip(other.seconds)
                .is_some_and(|(left, right)| (left - right).abs() <= 2.0)
    }

    /// Take over what the same song says elsewhere, so that a third one is compared with both.
    pub fn fill(&mut self, other: &Self) {
        if self.code.is_none() {
            self.code.clone_from(&other.code);
        }
        self.seconds = self.seconds.or(other.seconds);
    }

    /// A code says more than a length, and a length more than nothing.
    pub fn strength(&self) -> u8 {
        2 * u8::from(self.code.is_some()) + u8::from(self.seconds.is_some())
    }
}

/// The rows of one file without those that only repeat another one. Rows of one name are compared
/// from the one that says most to the one that says least, so that a row with names alone never
/// stands for two recordings. A recording keeps the place of its first row.
fn without_repeats(mut rows: Vec<Track>) -> Vec<Track> {
    let mut groups = HashMap::<String, Vec<usize>>::new();
    for (index, row) in rows.iter().enumerate() {
        groups.entry(row.id.clone()).or_default().push(index);
    }
    // The place in the list, the row that says most, and what all rows of the recording say.
    let mut kept = Vec::<(usize, usize, RecordingEvidence)>::new();
    for mut group in groups.into_values() {
        if rows[group[0]].provider != "import" {
            kept.push((group[0], group[0], RecordingEvidence::default()));
            continue;
        }
        let from = kept.len();
        group.sort_by_key(|index| {
            std::cmp::Reverse(RecordingEvidence::of(&rows[*index]).strength())
        });
        for index in group {
            let evidence = RecordingEvidence::of(&rows[index]);
            let fitting = (from..kept.len())
                .filter(|known| !kept[*known].2.contradicts(&evidence))
                .collect::<Vec<_>>();
            match fitting[..] {
                [] => kept.push((index, index, evidence)),
                [known] => {
                    kept[known].0 = kept[known].0.min(index);
                    kept[known].2.fill(&evidence);
                }
                // It could be any of them and adds nothing.
                _ => {}
            }
        }
    }
    kept.sort_by_key(|(place, ..)| *place);
    kept.into_iter()
        .map(|(_, row, evidence)| {
            let mut track = std::mem::take(&mut rows[row]);
            if track.isrc.is_none() {
                track.isrc = evidence.code;
            }
            if track.duration_seconds.is_none() {
                track.duration_seconds = evidence.seconds;
            }
            track
        })
        .collect()
}

/// The provider id of an imported song that needs one of its own, because another recording has
/// the id made of the names. Playlist files make the same one. `attempt` counts further ones.
pub fn own_import_id(track: &Track, names_id: &str, attempt: usize) -> String {
    let mut says = match recording_code(track) {
        Some(code) => format!("isrc:{code}"),
        None => {
            let seconds =
                known_duration(track).map_or(String::new(), |value| format!("{value:.0}"));
            format!("\nduration:{seconds}")
        }
    };
    if attempt > 0 {
        says.push_str(&format!("\n{attempt}"));
    }
    format!(
        "{:x}",
        Sha256::digest(format!("import:{names_id}\n{says}").as_bytes())
    )
}

/// Whether a song still has the names of another one, as the id of an import is made of them.
pub fn same_names(left: &Track, right: &Track) -> bool {
    let names = |track: &Track| {
        let version = track.version.as_deref().unwrap_or_default();
        [track.artist.as_str(), track.title.as_str(), version]
            .map(|name| name.trim().to_lowercase())
    };
    names(left) == names(right)
}

/// One key for names that differ in width or composition only ("ＡＢＣ", "é" as two characters).
/// Other compatibility characters stay what they are: "②" is not "2". Only a place to look:
/// equal names prove nothing.
pub fn names_key(track: &Track) -> String {
    let nfkc = icu_normalizer::ComposingNormalizerBorrowed::new_nfkc();
    let nfc = icu_normalizer::ComposingNormalizerBorrowed::new_nfc();
    let one_width = |name: &str| {
        let mut text = String::with_capacity(name.len());
        for c in name.chars() {
            match c {
                '\u{3000}' | '\u{ff01}'..='\u{ff5e}' | '\u{ff61}'..='\u{ff9f}' => {
                    text.push_str(&nfkc.normalize(c.encode_utf8(&mut [0; 4])));
                }
                _ => text.push(c),
            }
        }
        nfc.normalize(&text).to_lowercase()
    };
    let version = track.version.as_deref().unwrap_or_default().trim();
    names_hash([track.artist.as_str(), track.title.as_str(), version].map(one_width))
}

fn make_track(artist: &str, title: &str, version: Option<String>) -> Result<Track, String> {
    make_track_with_missing_artist(artist, title, version, false)
}
fn make_track_with_missing_artist(
    artist: &str,
    title: &str,
    version: Option<String>,
    allow_missing_artist: bool,
) -> Result<Track, String> {
    let artist = artist.trim();
    let title = title.trim();
    if (!allow_missing_artist && artist.is_empty()) || title.is_empty() {
        return Err(if title.is_empty() {
            "Track title is required".into()
        } else {
            "Artist is required".into()
        });
    }
    let identity = format!(
        "{}\n{}\n{}",
        artist.to_lowercase(),
        title.to_lowercase(),
        version.as_deref().unwrap_or("").trim().to_lowercase()
    );
    let id = format!("{:x}", Sha256::digest(identity.as_bytes()));
    Ok(Track {
        id: format!("import:{id}"),
        provider: "import".into(),
        provider_id: id,
        artist: artist.into(),
        title: title.into(),
        version,
        provenance: serde_json::json!({"identity":"unverified user import"}),
        ..Default::default()
    })
}
fn split_version(title: &str) -> (String, Option<String>) {
    let title = title.trim();
    if let Some((prefix, version)) = crate::matching::split_balanced_trailing_parenthetical(title) {
        let tokens = version
            .to_lowercase()
            .split(|character: char| !character.is_alphanumeric())
            .filter(|token| !token.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if [
            "mix",
            "remix",
            "edit",
            "version",
            "dub",
            "instrumental",
            "extended",
            "original",
        ]
        .iter()
        .any(|marker| tokens.iter().any(|token| token == marker))
        {
            return (prefix.into(), Some(version.into()));
        }
    }
    (title.into(), None)
}
fn tracklist(text: &str) -> Result<Vec<Track>, String> {
    let mut tracks = Vec::new();
    let mut ids = HashSet::new();
    for (line_no, line) in text.lines().enumerate() {
        let mut line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(index) = line.find(|c: char| !c.is_ascii_digit()) {
            let tail = &line[index..];
            if index > 0 && (tail.starts_with(". ") || tail.starts_with(") ")) {
                line = tail[2..].trim();
            }
        }
        let parts = line
            .split_once(" - ")
            .or_else(|| line.split_once(" — "))
            .or_else(|| line.split_once(" – "))
            .ok_or_else(|| format!("Line {}: expected Artist - Title (Version)", line_no + 1))?;
        let (title, version) = split_version(parts.1);
        let t = make_track(parts.0, &title, version)
            .map_err(|e| format!("Line {}: {e}", line_no + 1))?;
        if ids.insert(t.id.clone()) {
            tracks.push(t)
        }
        if tracks.len() > 10000 {
            return Err("Import is limited to 10,000 tracks".into());
        }
    }
    if tracks.is_empty() {
        return Err("No tracks found in the import".into());
    }
    Ok(tracks)
}
fn csv_tracks(text: &str) -> Result<Vec<Track>, String> {
    let mut reader = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .from_reader(text.as_bytes());
    let headers = reader.headers().map_err(|e| e.to_string())?.clone();
    let column = |names: &[&str]| {
        headers
            .iter()
            .position(|h| names.iter().any(|n| h.eq_ignore_ascii_case(n)))
    };
    let artist = column(&["artist", "artists", "artist name", "artist name(s)"])
        .ok_or("CSV requires an artist column")?;
    let title = column(&["title", "track", "track title", "track name"])
        .ok_or("CSV requires a title column")?;
    let spotify_uri = column(&[
        "track uri",
        "track_uri",
        "spotify uri",
        "spotify_uri",
        "spotify track id",
    ]);
    let album = column(&["album", "album name"]);
    let release_date = column(&["release date", "album release date", "release_date"]);
    let artwork = column(&["artwork_url", "album image url"]);
    let isrc = column(&["isrc"]);
    let duration_ms = column(&["track duration (ms)", "duration (ms)", "duration_ms"]);
    let rank = column(&["rank", "chart rank", "chart position"]);
    let position = column(&["position", "track position", "track number", "track no."]);
    let spotify_export = spotify_uri.is_some() || column(&["artist name(s)"]).is_some();
    let version = column(&["version", "remix", "mix"]);
    let label = column(&["label"]);
    let genre = column(&["genre"]);
    let bpm = column(&["bpm"]);
    let key = column(&["key"]);
    let duration = column(&["duration", "duration_seconds"]);
    let url = column(&["url", "source_url", "sourceurl"]);
    let mut result = Vec::<Track>::new();
    for (n, row) in reader.records().enumerate() {
        let row = row.map_err(|e| format!("CSV row {}: {e}", n + 2))?;
        let value = |idx: Option<usize>| {
            idx.and_then(|i| row.get(i))
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        let (title, parsed_version) = split_version(row.get(title).unwrap_or(""));
        // Real exports may leave artist credits blank for individual rows. Keep
        // the missing value empty instead of inventing an artist or rejecting
        // otherwise usable rows from the entire file.
        let mut t = make_track_with_missing_artist(
            row.get(artist).unwrap_or(""),
            &title,
            value(version).or(parsed_version),
            true,
        )?;
        t.album = value(album);
        t.release_date = value(release_date);
        t.isrc = value(isrc);
        if let Some(raw_rank) = value(rank) {
            t.provenance["sourceRank"] = serde_json::json!(raw_rank);
            if let Ok(value) = raw_rank.parse::<u32>() {
                if value > 0 {
                    t.rank = Some(value);
                }
            }
        }
        if let Some(raw_position) = value(position) {
            // Keep source notation such as Discogs' A1/B2 intact; it is not a
            // verified catalog rank and must not be replaced by row order.
            t.provenance["sourcePosition"] = serde_json::json!(raw_position);
        }
        if spotify_export {
            t.provenance["importFormat"] = serde_json::json!("spotify-csv");
            t.provenance["playlistPosition"] = serde_json::json!(n + 1);
        }
        if let Some(reference) = value(spotify_uri) {
            t.provenance["originalSpotifyReference"] = serde_json::json!(&reference);
            if let Some(id) =
                spotify_track_id(&reference).map_err(|e| format!("CSV row {}: {e}", n + 2))?
            {
                t.id = format!("spotify:{id}");
                t.provider = "spotify".into();
                t.provider_id = id.clone();
                t.source_url = format!("https://open.spotify.com/track/{id}");
            }
        }
        if let Some(image) = value(artwork) {
            let u = url::Url::parse(&image)
                .map_err(|_| format!("CSV row {}: invalid artwork URL", n + 2))?;
            if !matches!(u.scheme(), "https" | "http") {
                return Err("Artwork URLs must be HTTP(S)".into());
            }
            t.artwork_url = Some(image);
        }
        t.label = value(label);
        t.genre = value(genre);
        t.key = value(key).filter(|v| !spotify_export || v.parse::<i32>().is_err());
        if spotify_export {
            if let Some(raw_key) = value(key) {
                t.provenance["originalKey"] = serde_json::json!(raw_key);
            }
        }

        if let Some(v) = value(bpm) {
            let parsed_bpm: f64 = v
                .parse()
                .map_err(|_| format!("CSV row {}: invalid BPM", n + 2))?;
            if !parsed_bpm.is_finite() || parsed_bpm <= 0.0 {
                return Err(format!("CSV row {}: BPM must be positive", n + 2));
            }
            t.bpm = Some(parsed_bpm);
        }
        if let Some(v) = value(duration) {
            let n: f64 = if let Some((m, s)) = v.split_once(':') {
                m.parse::<f64>().map_err(|_| "Invalid duration minutes")? * 60.0
                    + s.parse::<f64>().map_err(|_| "Invalid duration seconds")?
            } else {
                v.parse().map_err(|_| "Invalid duration")?
            };
            if !n.is_finite() || n <= 0.0 {
                return Err("Duration must be positive".into());
            }
            t.duration_seconds = Some(n);
        }
        if let Some(ms) = value(duration_ms) {
            let milliseconds: f64 = ms
                .parse()
                .map_err(|_| format!("CSV row {}: invalid duration milliseconds", n + 2))?;
            if !milliseconds.is_finite() || milliseconds <= 0.0 {
                return Err(format!(
                    "CSV row {}: duration milliseconds must be positive",
                    n + 2
                ));
            }
            t.duration_seconds = Some(milliseconds / 1000.0);
        }
        if let Some(v) = value(url) {
            let parsed =
                url::Url::parse(&v).map_err(|_| format!("CSV row {}: invalid URL", n + 2))?;
            if !matches!(parsed.scheme(), "https" | "http") {
                return Err("CSV source URLs must be HTTP(S)".into());
            }
            if t.provider == "spotify" {
                t.provenance["additionalSourceUrl"] = serde_json::json!(v);
            } else {
                t.source_url = v;
            }
        }
        result.push(t);
    }
    // Different recordings of one name still share its id here. They are given their own ones
    // where they are compared with the library.
    let result = without_repeats(result);
    if result.len() > 10000 {
        return Err("Import is limited to 10,000 tracks".into());
    }
    if result.is_empty() {
        return Err("CSV contains no tracks".into());
    }
    Ok(result)
}
/// CSV reference IDs are checked locally; this does not authenticate Spotify access.
fn spotify_track_id(reference: &str) -> Result<Option<String>, String> {
    let reference = reference.trim();
    if reference.starts_with("spotify:local:") {
        return Ok(None);
    }
    let id = if let Some(id) = reference.strip_prefix("spotify:track:") {
        id.to_string()
    } else if reference.len() == 22 && reference.bytes().all(|b| b.is_ascii_alphanumeric()) {
        reference.to_string()
    } else {
        let parsed =
            url::Url::parse(reference).map_err(|_| "Invalid Spotify track URI, URL, or ID")?;
        if parsed.scheme() != "https"
            || parsed.host_str() != Some("open.spotify.com")
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.port().is_some_and(|p| p != 443)
        {
            return Err("Spotify track URLs must use https://open.spotify.com".into());
        }
        let parts = parsed
            .path_segments()
            .ok_or("Invalid Spotify track URL")?
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>();
        match parts.as_slice() {
            ["track", id] => id.to_string(),
            [locale, "track", id] if locale.starts_with("intl-") => id.to_string(),
            _ => return Err("Expected an individual Spotify music track reference".into()),
        }
    };
    if id.len() != 22 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err("Spotify track IDs must contain 22 letters or digits".into());
    }
    Ok(Some(id))
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_rows_of_one_name_are_dropped_only_as_the_same_recording() {
        let read = |rows: &str| {
            parse(&format!("artist,title,isrc,duration\n{rows}"), "csv")
                .unwrap()
                .into_iter()
                .map(|track| (track.title, track.isrc.unwrap_or_default()))
                .collect::<Vec<_>>()
        };
        let pair = |title: &str, isrc: &str| (title.to_owned(), isrc.to_owned());
        let (one, two) = ("USABC2400001", "USABC2400002");
        assert_eq!(
            read(&format!("Example,2,{one},180\nExample,②,{two},245\n")),
            [pair("2", one), pair("②", two)]
        );
        assert_eq!(
            read(&format!("Example,②,{two},245\nExample,2,{one},180\n")),
            [pair("②", two), pair("2", one)]
        );
        assert_eq!(
            read(&format!("Example,2,{one},180\nExample,2,{two},180\n")),
            [pair("2", one), pair("2", two)]
        );
        assert_eq!(read("Example,2,,180\nExample,2,,245\n").len(), 2);
        // The same row twice, and one that says less.
        assert_eq!(
            read(&format!(
                "Example,2,{one},180\nexample,2,{one},181\nExample,2,,\n"
            )),
            [pair("2", one)]
        );
        // Names alone stand for neither of two recordings, wherever they are.
        let rows = [
            "Example,2,,\n".to_owned(),
            format!("Example,2,{one},180\n"),
            format!("Example,2,{two},245\n"),
        ];
        for order in [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ] {
            let mut found = read(&order.map(|row| rows[row].clone()).concat());
            found.sort();
            assert_eq!(found, [pair("2", one), pair("2", two)], "{order:?}");
        }
        // With one recording they are the same row, which says what both say.
        assert_eq!(read(&(rows[0].clone() + &rows[1])), [pair("2", one)]);
        // One code on two clearly different lengths.
        let reused = format!("Example,2,{one},180\nExample,2,{one},245\n");
        assert_eq!(read(&reused).len(), 2);
        // A length joins a code only once.
        let lengths = format!("Example,2,{one},\nExample,2,,180\nExample,2,,300\n");
        assert_eq!(read(&lengths), [pair("2", one), pair("2", "")]);
        // Width and composition are spelling, other compatibility characters are not.
        let key = |line: &str| names_key(&parse(line, "tracklist").unwrap()[0]);
        for (left, right) in [
            ("ＡＢＣ - Ｓｏｎｇ　２", "abc - Song 2"),
            ("ABC - ｶﾞｰﾙ", "ABC - ガール"),
            ("ABC - Cafe\u{301}", "ABC - Café"),
        ] {
            assert_eq!(key(left), key(right), "{left}");
        }
        for (left, right) in [("ABC - 2", "ABC - ②"), ("ABC - x2", "ABC - x²")] {
            assert_ne!(key(left), key(right), "{left}");
        }
        // The id made of the names is the one every version so far has written.
        let track = parse("ＡＢＣ - Ｓｏｎｇ", "tracklist").unwrap().remove(0);
        let id = format!("{:x}", Sha256::digest("ａｂｃ\nｓｏｎｇ\n".as_bytes()));
        assert_eq!(track.provider_id, id);
    }
    #[test]
    fn csv_splits_a_balanced_nested_main_version_without_inventing_duration() {
        let rows = parse(
            "Artist,Title\nTimmy Regisford,\"Sasa (Main Version (4:41))\"",
            "csv",
        )
        .unwrap();
        assert_eq!(rows[0].title, "Sasa");
        assert_eq!(rows[0].version.as_deref(), Some("Main Version (4:41)"));
        assert_eq!(rows[0].duration_seconds, None);
        assert_eq!(rows[0].provenance["identity"], "unverified user import");
    }

    #[test]
    fn import_version_markers_must_be_whole_tokens() {
        let rows = parse("Artist,Title\nArtist,\"Song (Diversion (4:41))\"", "csv").unwrap();
        assert_eq!(rows[0].title, "Song (Diversion (4:41))");
        assert_eq!(rows[0].version, None);
    }

    #[test]
    fn duplicates_are_exact_and_versions_distinct() {
        let t = parse(
            "1. A - B (Extended Mix)\nA - B (Extended Mix)\nA - B (Radio Edit)",
            "tracklist",
        )
        .unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].title, "B");
        assert_eq!(t[0].version.as_deref(), Some("Extended Mix"));
    }
    #[test]
    fn m3u_imports_extinf_metadata_and_discards_entry_locations() {
        let tracks = parse(
            "#EXTM3U\n#EXTINF:245,Artist - Night (Extended Mix)\n../private/Night.flac\n#EXTINF:-1,Other — Dawn\nhttps://example.test/audio.mp3?token=secret",
            "m3u8",
        ).unwrap();
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].artist, "Artist");
        assert_eq!(tracks[0].title, "Night");
        assert_eq!(tracks[0].version.as_deref(), Some("Extended Mix"));
        assert_eq!(tracks[0].provenance["playlistPosition"], 1);
        assert!(tracks
            .iter()
            .all(|t| t.local_path.is_none() && t.source_url.is_empty()));
        let serialized = serde_json::to_string(&tracks).unwrap();
        assert!(!serialized.contains("private"));
        assert!(!serialized.contains("token"));
    }
    #[test]
    fn m3u_without_extinf_metadata_is_rejected() {
        assert!(parse("#EXTM3U\n/song.flac", "m3u").is_err());
        assert!(parse("#EXTINF:123,Missing separator\n/song.flac", "m3u").is_err());
    }
    #[test]
    fn csv_handles_commas_and_missing_fields() {
        let t = parse(
            "artist,title,version,bpm,key\n\"Artist, Other\",Title,Original Mix,123.5,Am",
            "csv",
        )
        .unwrap();
        assert_eq!(t[0].artist, "Artist, Other");
        assert_eq!(t[0].bpm, Some(123.5));
        assert_eq!(t[0].duration_seconds, None);
    }
    #[test]
    fn csv_preserves_title_when_artist_credit_is_blank_without_guessing() {
        let tracks = parse(
            "Artist,Title,Position\n,Uncredited recording,1\nKnown Artist,Known recording,2",
            "csv",
        )
        .unwrap();
        assert_eq!(tracks.len(), 2);
        assert!(tracks[0].artist.is_empty());
        assert_eq!(tracks[0].title, "Uncredited recording");
        assert_eq!(tracks[0].provenance["identity"], "unverified user import");
        assert_eq!(tracks[1].artist, "Known Artist");
        assert!(parse("Artist,Title\nArtist,\n", "csv").is_err());
    }
    #[test]
    fn csv_preserves_explicit_rank_and_disc_position_notation() {
        let tracks = parse(
            "Artist,Title,Rank,Position\nArtist,Track one,3,A1\nArtist,Track two,0,B2",
            "csv",
        )
        .unwrap();
        assert_eq!(tracks[0].rank, Some(3));
        assert_eq!(tracks[0].provenance["sourceRank"], "3");
        assert_eq!(tracks[0].provenance["sourcePosition"], "A1");
        assert_eq!(tracks[1].rank, None);
        assert_eq!(tracks[1].provenance["sourcePosition"], "B2");
    }
    #[test]
    fn bad_row_fails_without_partial_import() {
        assert!(parse("A - B\ninvalid", "tracklist").is_err());
        assert!(parse("artist,title,bpm\nA,B,NaN", "csv").is_err());
    }
    #[test]
    fn spotify_exports_keep_identity_order_and_metadata() {
        let text = "Track URI,Track Name,Artist Name(s),Album Name,Track Duration (ms),ISRC,Album Release Date,Key\nspotify:track:0123456789ABCDEFGHIJKL,Night (Extended Mix),Artist;Other,Release,360500,TESTISRC,2026-01-01,0\nspotify:track:ABCDEFGHIJKLMNOPQRSTUV,Night (Extended Mix),Artist;Other,Release,360500,,,";
        let tracks = parse(text, "csv").unwrap();
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].provider, "spotify");
        assert_eq!(tracks[0].id, "spotify:0123456789ABCDEFGHIJKL");
        assert_eq!(tracks[0].title, "Night");
        assert_eq!(tracks[0].version.as_deref(), Some("Extended Mix"));
        assert_eq!(tracks[0].duration_seconds, Some(360.5));
        assert_eq!(tracks[0].album.as_deref(), Some("Release"));
        assert_eq!(tracks[0].isrc.as_deref(), Some("TESTISRC"));
        assert_eq!(tracks[0].rank, None);
        assert_eq!(tracks[0].key, None);
        assert_eq!(tracks[0].provenance["playlistPosition"], 1);
        assert_eq!(tracks[1].provenance["playlistPosition"], 2);
    }
    #[test]
    fn spotify_links_are_canonical_and_untrusted_hosts_rejected() {
        assert_eq!(
            spotify_track_id(
                "https://open.spotify.com/intl-en/track/0123456789ABCDEFGHIJKL?si=ignored"
            )
            .unwrap()
            .as_deref(),
            Some("0123456789ABCDEFGHIJKL")
        );
        assert!(spotify_track_id(
            "https://open.spotify.com.attacker.test/track/0123456789ABCDEFGHIJKL"
        )
        .is_err());
        assert!(spotify_track_id("spotify:episode:0123456789ABCDEFGHIJKL").is_err());
        assert!(spotify_track_id("spotify:track:short").is_err());
    }
    #[test]
    fn repeated_spotify_identity_deduplicates_and_local_files_remain_unverified() {
        let tracks=parse("Track URI,Track Name,Artist Name(s)\nspotify:track:0123456789ABCDEFGHIJKL,Title,Artist\nspotify:track:0123456789ABCDEFGHIJKL,Title,Artist\nspotify:local:Artist:Album:Local:240,Local,Artist","csv").unwrap();
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[1].provider, "import");
        assert!(tracks[1].source_url.is_empty());
    }
    #[test]
    fn m3u_preserves_duplicate_occurrences_and_extinf_only_entries() {
        let tracks = parse(
            "#EXTM3U\n#EXTINF:180,Artist - Song\n#EXTINF:180,Artist - Song\n#EXTINF:-1,Guest — Unknown\n",
            "m3u8",
        )
        .unwrap();
        assert_eq!(tracks.len(), 3);
        assert_eq!(tracks[0].id, tracks[1].id);
        assert_eq!(tracks[2].artist, "Guest");
        assert_eq!(tracks[2].title, "Unknown");
    }
    #[test]
    fn invalid_spotify_duration_fails_the_import() {
        assert!(parse("Track URI,Track Name,Artist Name(s),Track Duration (ms)\nspotify:track:0123456789ABCDEFGHIJKL,Title,Artist,NaN","csv").is_err());
    }
}
