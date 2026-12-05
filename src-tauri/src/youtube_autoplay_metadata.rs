//! Music metadata for YouTube video rows (autoplay Mix entries, browser-captured
//! playlist rows). Such rows can lack artist, album and artwork; the playback
//! extraction of the exact same video has them. Fill only empty, non-manual
//! fields and keep identity unverified.
use crate::models::{Candidate, Track};
use serde_json::{json, Value};

/// Key under the extraction's `source_metadata` that carries these fields.
pub(crate) const FIELDS_KEY: &str = "youtubeMusicFields";

fn clean(value: &Value, limit: usize) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty() && text.chars().count() <= limit && !text.chars().any(char::is_control))
        .then(|| text.to_owned())
}

fn safe_https(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|parsed| {
        parsed.scheme() == "https"
            && parsed.username().is_empty()
            && parsed.password().is_none()
            && parsed.host_str().is_some()
    })
}

/// The `thumbnail` string, else the last (best-ranked) safe `thumbnails[].url`.
pub(crate) fn best_https_thumbnail(thumbnail: &Value, thumbnails: &Value) -> Option<String> {
    thumbnail
        .as_str()
        .filter(|url| safe_https(url))
        .map(str::to_owned)
        .or_else(|| {
            thumbnails.as_array().and_then(|items| {
                items.iter().rev().find_map(|item| {
                    item["url"]
                        .as_str()
                        .filter(|url| safe_https(url))
                        .map(str::to_owned)
                })
            })
        })
}

pub(crate) fn fallback_thumbnail(video_id: &str) -> String {
    format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg")
}

/// A channel that is plainly the artist: YouTube's auto-generated Topic channel.
fn topic_artist(info: &Value) -> Option<String> {
    ["channel", "uploader"].into_iter().find_map(|key| {
        let name = clean(&info[key], 200)?;
        let artist = name.strip_suffix(" - Topic")?.trim();
        (!artist.is_empty()).then(|| artist.to_owned())
    })
}

/// Bounded music fields of one yt-dlp extraction response.
pub(crate) fn extractor_music_fields(info: &Value) -> Option<Value> {
    let video_id = info["id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 64)?;
    let mut fields = serde_json::Map::new();
    fields.insert("videoId".into(), json!(video_id));
    let artists = info["artists"].as_array().and_then(|values| {
        if values.is_empty() || values.len() > 16 {
            return None;
        }
        values
            .iter()
            .map(|value| clean(value, 256))
            .collect::<Option<Vec<_>>>()
    });
    let artist = artists
        .map(|names| names.join(", "))
        .or_else(|| clean(&info["artist"], 512));
    if let Some(artist) = artist {
        fields.insert("artist".into(), json!(artist));
    } else if let Some(artist) = topic_artist(info) {
        fields.insert("topicArtist".into(), json!(artist));
    }
    if let Some(album) = clean(&info["album"], 512) {
        fields.insert("album".into(), json!(album));
    }
    let release = clean(&info["release_date"], 8)
        .filter(|date| date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()))
        .map(|date| format!("{}-{}-{}", &date[..4], &date[4..6], &date[6..]))
        .or_else(|| {
            info["release_year"]
                .as_u64()
                .filter(|year| (1000..=2999).contains(year))
                .map(|year| year.to_string())
        });
    if let Some(release) = release {
        fields.insert("releaseDate".into(), json!(release));
    }
    if let Some(url) = best_https_thumbnail(&info["thumbnail"], &info["thumbnails"]) {
        fields.insert("artworkUrl".into(), json!(url));
    }
    (fields.len() > 1).then(|| Value::Object(fields))
}

fn blank(value: &Option<String>) -> bool {
    value.as_ref().is_none_or(|text| text.trim().is_empty())
}

/// Fill the empty, non-manual music fields of a YouTube video row from the
/// extraction of the exact same video. Returns whether anything changed.
pub(crate) fn fill_track(track: &mut Track, candidate: &Candidate, captured_at: &str) -> bool {
    if track.provider != "youtube"
        || track.playback_range.is_some()
        || candidate.provider != "youtube"
        || track.id != format!("youtube:{}", track.provider_id)
        || candidate.id != track.id
    {
        return false;
    }
    let Some(metadata) = candidate.source_metadata.as_ref() else {
        return false;
    };
    let fields = &metadata[FIELDS_KEY];
    if !fields.is_object()
        || metadata["resolvedProviderId"].as_str() != Some(track.provider_id.as_str())
        || fields["videoId"].as_str() != Some(track.provider_id.as_str())
    {
        return false;
    }
    let manual = |name: &str| track.provenance["manualFields"][name] == true;
    let (manual_artist, manual_album, manual_date, manual_art) = (
        manual("artist"),
        manual("album"),
        manual("releaseDate"),
        manual("artworkUrl"),
    );
    let mut sources: Vec<(&'static str, &'static str)> = Vec::new();
    if track.artist.trim().is_empty() && !manual_artist {
        if let Some(artist) = fields["artist"].as_str().filter(|a| !a.trim().is_empty()) {
            track.artist = artist.to_owned();
            sources.push(("artist", "extractorArtist"));
        } else if let Some(artist) = fields["topicArtist"]
            .as_str()
            .filter(|a| !a.trim().is_empty())
        {
            track.artist = artist.to_owned();
            sources.push(("artist", "topicChannel"));
        }
    }
    for (name, blocked, slot, key) in [
        ("album", manual_album, &mut track.album, "album"),
        (
            "releaseDate",
            manual_date,
            &mut track.release_date,
            "releaseDate",
        ),
        (
            "artworkUrl",
            manual_art,
            &mut track.artwork_url,
            "artworkUrl",
        ),
    ] {
        if blocked || !blank(slot) {
            continue;
        }
        if let Some(value) = fields[key].as_str().filter(|v| !v.trim().is_empty()) {
            *slot = Some(value.to_owned());
            sources.push((name, "extractor"));
        }
    }
    if sources.is_empty() {
        return false;
    }
    if !track.provenance.is_object() {
        track.provenance = json!({});
    }
    if !track.provenance["fieldSources"].is_object() {
        track.provenance["fieldSources"] = json!({});
    }
    for (name, basis) in sources {
        track.provenance["fieldSources"][name] = json!({
            "provider": "youtube",
            "url": candidate.url,
            "capturedAt": captured_at,
            "verified": false,
            "basis": basis,
        });
    }
    true
}

/// Apply the same fill to the saved row of this track, if one exists. The row's
/// own `manualFields` decide; the Store merge path keeps library membership.
pub(crate) fn update_saved_row(store: &crate::storage::Store, candidate: &Candidate) {
    let Ok(Some(mut row)) = store.get_track(&candidate.id) else {
        return;
    };
    if fill_track(&mut row, candidate, &chrono::Utc::now().to_rfc3339()) {
        let _ = store.cache_track(&row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> Value {
        json!({
            "id": "EaSdMWyQwF8",
            "title": "\"Bullumba\" Landestoy: El vals de Santo Domingo",
            "artist": "Daniil Trifonov, Rafael Bullumba Landestoy",
            "artists": ["Daniil Trifonov", "Rafael Bullumba Landestoy"],
            "album": "\"Bullumba\" Landestoy: El vals de Santo Domingo",
            "track": "\"Bullumba\" Landestoy: El vals de Santo Domingo",
            "release_year": 2026,
            "thumbnail": "https://i.ytimg.com/vi/EaSdMWyQwF8/maxresdefault.jpg",
            "uploader": "Daniil Trifonov",
            "channel": "Daniil Trifonov"
        })
    }

    fn candidate_for(info: &Value) -> Candidate {
        Candidate {
            id: "youtube:EaSdMWyQwF8".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=EaSdMWyQwF8".into(),
            source_metadata: Some(json!({
                "resolvedProviderId": "EaSdMWyQwF8",
                FIELDS_KEY: extractor_music_fields(info).unwrap(),
            })),
            ..Candidate::default()
        }
    }

    fn autoplay_track() -> Track {
        Track {
            id: "youtube:EaSdMWyQwF8".into(),
            provider: "youtube".into(),
            provider_id: "EaSdMWyQwF8".into(),
            source_url: "https://www.youtube.com/watch?v=EaSdMWyQwF8".into(),
            title: "\"Bullumba\" Landestoy: El vals de Santo Domingo".into(),
            provenance: json!({
                "sourceKind": "youtubeRadio",
                "identity": "unverified YouTube autoplay recommendation",
                "uploader": "Daniil Trifonov"
            }),
            ..Track::default()
        }
    }

    #[test]
    fn bullumba_extraction_fills_empty_fields_and_records_unverified_sources() {
        let candidate = candidate_for(&info());
        let mut track = autoplay_track();
        assert!(fill_track(&mut track, &candidate, "2026-12-05T00:00:00Z"));
        assert_eq!(track.artist, "Daniil Trifonov, Rafael Bullumba Landestoy");
        assert_eq!(
            track.album.as_deref(),
            Some("\"Bullumba\" Landestoy: El vals de Santo Domingo")
        );
        assert_eq!(track.release_date.as_deref(), Some("2026"));
        assert_eq!(
            track.artwork_url.as_deref(),
            Some("https://i.ytimg.com/vi/EaSdMWyQwF8/maxresdefault.jpg")
        );
        assert_eq!(
            track.provenance["identity"],
            "unverified YouTube autoplay recommendation"
        );
        for field in ["artist", "album", "releaseDate", "artworkUrl"] {
            let source = &track.provenance["fieldSources"][field];
            assert_eq!(source["provider"], "youtube", "{field}");
            assert_eq!(source["verified"], false, "{field}");
            assert_eq!(source["url"], candidate.url, "{field}");
            assert_eq!(source["capturedAt"], "2026-12-05T00:00:00Z", "{field}");
        }
        assert!(!fill_track(&mut track, &candidate, "later"));
    }

    #[test]
    fn existing_and_manual_fields_are_never_replaced() {
        let candidate = candidate_for(&info());
        let mut track = autoplay_track();
        track.artist = "Chosen Artist".into();
        track.album = Some("Chosen Album".into());
        track.provenance["manualFields"] = json!({"releaseDate": true, "artworkUrl": true});
        assert!(!fill_track(&mut track, &candidate, "now"));
        assert_eq!(track.artist, "Chosen Artist");
        assert_eq!(track.album.as_deref(), Some("Chosen Album"));
        assert!(track.release_date.is_none() && track.artwork_url.is_none());

        let mut manual = autoplay_track();
        manual.provenance["manualFields"] = json!({"artist": true, "album": true});
        assert!(fill_track(&mut manual, &candidate, "now"));
        assert!(manual.artist.is_empty() && manual.album.is_none());
        assert_eq!(manual.release_date.as_deref(), Some("2026"));
        assert!(manual.provenance["fieldSources"]["artist"].is_null());
    }

    #[test]
    fn only_the_exact_video_of_an_autoplay_track_is_applied() {
        let candidate = candidate_for(&info());
        let mut other = autoplay_track();
        other.id = "youtube:different01".into();
        other.provider_id = "different01".into();
        assert!(!fill_track(&mut other, &candidate, "now"));
        assert!(other.artist.is_empty());

        let mut stale = candidate.clone();
        stale.source_metadata.as_mut().unwrap()["resolvedProviderId"] = json!("different01");
        let mut track = autoplay_track();
        assert!(!fill_track(&mut track, &stale, "now"));

        let mut mismatched = candidate.clone();
        mismatched.source_metadata.as_mut().unwrap()[FIELDS_KEY]["videoId"] = json!("different01");
        assert!(!fill_track(&mut track, &mismatched, "now"));

        let mut catalog = autoplay_track();
        catalog.provider = "spotify".into();
        assert!(!fill_track(&mut catalog, &candidate, "now"));
        assert!(catalog.artist.is_empty());
        let mut ranged = autoplay_track();
        ranged.playback_range = Some(crate::models::PlaybackRange {
            parent_track_id: "youtube:EaSdMWyQwF8".into(),
            chapter_id: "chapter-0".into(),
            source_url: ranged.source_url.clone(),
            start_time: 0.0,
            end_time: 10.0,
            parent_title: "Parent".into(),
            parent_duration_seconds: None,
        });
        assert!(!fill_track(&mut ranged, &candidate, "now"));
    }

    #[test]
    fn browser_captured_playlist_rows_are_filled_and_keep_their_capture_provenance() {
        let info = json!({
            "id": "gS5AmhYLMEs",
            "title": "Goran Bregović - Kustino oro - (audio) - 1988",
            "artists": ["Goran Bregović"],
            "album": "Kustino oro",
            "thumbnails": [{"url": "https://i.ytimg.com/vi/gS5AmhYLMEs/hq720.jpg"}]
        });
        let candidate = Candidate {
            id: "youtube:gS5AmhYLMEs".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=gS5AmhYLMEs".into(),
            source_metadata: Some(json!({
                "resolvedProviderId": "gS5AmhYLMEs",
                FIELDS_KEY: extractor_music_fields(&info).unwrap(),
            })),
            ..Candidate::default()
        };
        let mut row = Track {
            id: "youtube:gS5AmhYLMEs".into(),
            provider: "youtube".into(),
            provider_id: "gS5AmhYLMEs".into(),
            source_url: candidate.url.clone(),
            title: "Goran Bregović - Kustino oro - (audio) - 1988".into(),
            album: Some(String::new()),
            favorite: true,
            provenance: json!({
                "browserImport": true,
                "identity": "unverified browser capture",
                "sourceKind": "playlist",
                "fieldSources": {"title": {"provider":"youtube","verified":false}}
            }),
            ..Track::default()
        };
        assert!(fill_track(&mut row, &candidate, "now"));
        assert_eq!(row.artist, "Goran Bregović");
        assert_eq!(row.album.as_deref(), Some("Kustino oro"));
        assert_eq!(
            row.artwork_url.as_deref(),
            Some("https://i.ytimg.com/vi/gS5AmhYLMEs/hq720.jpg")
        );
        assert!(row.release_date.is_none());
        assert_eq!(row.provenance["identity"], "unverified browser capture");
        assert_eq!(row.provenance["sourceKind"], "playlist");
        assert_eq!(
            row.provenance["fieldSources"]["title"]["provider"],
            "youtube"
        );
        assert_eq!(row.provenance["fieldSources"]["artist"]["verified"], false);
        assert!(row.favorite);
    }

    #[test]
    fn topic_channel_is_the_only_artist_fallback() {
        let mut topic = json!({"id":"EaSdMWyQwF8","channel":"Some Artist - Topic","uploader":"Some Artist - Topic"});
        let fields = extractor_music_fields(&topic).unwrap();
        assert_eq!(fields["topicArtist"], "Some Artist");
        assert!(fields["artist"].is_null());
        let mut track = autoplay_track();
        assert!(fill_track(&mut track, &candidate_for(&topic), "now"));
        assert_eq!(track.artist, "Some Artist");
        assert_eq!(
            track.provenance["fieldSources"]["artist"]["basis"],
            "topicChannel"
        );

        topic["channel"] = json!("Some Label");
        topic["uploader"] = json!("Some Label");
        topic["channel_is_verified"] = json!(true);
        assert!(extractor_music_fields(&topic).is_none());

        let mut music = info();
        music["artists"] = Value::Null;
        music["artist"] = Value::Null;
        music["channel"] = json!("Daniil Trifonov");
        let fields = extractor_music_fields(&music).unwrap();
        assert!(fields["artist"].is_null() && fields["topicArtist"].is_null());
    }

    #[test]
    fn structured_artist_beats_topic_and_release_date_is_formatted() {
        let mut data = info();
        data["channel"] = json!("Someone Else - Topic");
        data["release_date"] = json!("20260115");
        let fields = extractor_music_fields(&data).unwrap();
        assert_eq!(
            fields["artist"],
            "Daniil Trifonov, Rafael Bullumba Landestoy"
        );
        assert!(fields["topicArtist"].is_null());
        assert_eq!(fields["releaseDate"], "2026-01-15");
    }

    #[test]
    fn thumbnails_prefer_the_thumbnail_then_the_best_https_entry_then_the_video_frame() {
        let list = json!([
            {"url":"http://i.ytimg.com/vi/x/default.jpg"},
            {"url":"https://i.ytimg.com/vi/x/hq720.jpg"},
            {"url":"https://user:pw@i.ytimg.com/vi/x/bad.jpg"},
            {"url":"data:image/png;base64,AAAA"}
        ]);
        assert_eq!(
            best_https_thumbnail(&Value::Null, &list).as_deref(),
            Some("https://i.ytimg.com/vi/x/hq720.jpg")
        );
        assert_eq!(
            best_https_thumbnail(&json!("https://example.test/a.jpg"), &list).as_deref(),
            Some("https://example.test/a.jpg")
        );
        assert!(
            best_https_thumbnail(&Value::Null, &json!([{"url":"http://a.test/x.jpg"}])).is_none()
        );
        assert_eq!(
            fallback_thumbnail("EaSdMWyQwF8"),
            "https://i.ytimg.com/vi/EaSdMWyQwF8/hqdefault.jpg"
        );
    }
}
