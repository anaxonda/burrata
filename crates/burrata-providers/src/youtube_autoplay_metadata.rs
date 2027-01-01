//! Music metadata for YouTube video rows (autoplay Mix entries, browser-captured
//! playlist rows). Such rows can lack artist, album and artwork; the playback
//! extraction of the exact same video has them. Fill only empty, non-manual
//! fields and keep identity unverified.
use crate::models::{Candidate, Track};
use serde_json::{json, Value};

/// Key under the extraction's `source_metadata` that carries these fields.
pub const FIELDS_KEY: &str = "youtubeMusicFields";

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
pub fn best_https_thumbnail(thumbnail: &Value, thumbnails: &Value) -> Option<String> {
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

pub fn fallback_thumbnail(video_id: &str) -> String {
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

/// Bounded music fields of the direct player response (`videoDetails` plus the
/// optional `microformat.playerMicroformatRenderer`). YouTube gives no artist or
/// album here, so only a Topic channel yields an artist; `channelName` feeds the
/// caption fallback in `fill_track`.
pub fn direct_music_fields(video_id: &str, details: &Value, microformat: &Value) -> Value {
    let mut fields = serde_json::Map::new();
    fields.insert("videoId".into(), json!(video_id));
    if let Some(author) = clean(&details["author"], 256) {
        if let Some(artist) = author
            .strip_suffix(" - Topic")
            .map(str::trim)
            .filter(|a| !a.is_empty())
        {
            fields.insert("topicArtist".into(), json!(artist));
        }
        fields.insert("channelName".into(), json!(author));
    }
    if let Some(url) = best_https_thumbnail(&Value::Null, &details["thumbnail"]["thumbnails"]) {
        fields.insert("artworkUrl".into(), json!(url));
    }
    if let Some(category) = clean(&microformat["category"], 128) {
        fields.insert("category".into(), json!(category));
    }
    if let Some(date) = clean(&microformat["publishDate"], 40) {
        fields.insert("publishDate".into(), json!(date));
    }
    Value::Object(fields)
}

/// Accent- and case-folded comparison key.
fn fold(text: &str) -> String {
    use icu_normalizer::DecomposingNormalizerBorrowed;
    DecomposingNormalizerBorrowed::new_nfd()
        .normalize(text)
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The leading segment of an "Artist - Title" caption, as written.
fn caption_first_segment(title: &str) -> Option<&str> {
    let position = [" - ", " \u{2013} ", " \u{2014} "]
        .into_iter()
        .filter_map(|separator| title.find(separator))
        .min()?;
    let first = title[..position].trim();
    let rest_start = position + title[position..].find(' ')? + 1;
    let rest = title[rest_start..]
        .trim_start_matches(['-', '\u{2013}', '\u{2014}'])
        .trim();
    (!first.is_empty() && !rest.is_empty()).then_some(first)
}

/// The caption's leading segment, only when it names the channel itself.
fn caption_channel_artist(track: &Track, fields: &Value) -> Option<String> {
    let first = caption_first_segment(&track.title)?;
    let key = fold(first);
    if key.is_empty() {
        return None;
    }
    let provenance = &track.provenance;
    [
        &fields["channelName"],
        &provenance["uploader"],
        &provenance["channel"],
        &provenance["channelName"],
    ]
    .into_iter()
    .filter_map(|value| value.as_str())
    .map(|name| name.trim().strip_suffix(" - Topic").unwrap_or(name.trim()))
    .any(|name| fold(name) == key)
    .then(|| first.to_owned())
}

/// Bounded music fields of one yt-dlp extraction response.
pub fn extractor_music_fields(info: &Value) -> Option<Value> {
    let video_id = info["id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 64)?;
    let mut fields = serde_json::Map::new();
    fields.insert("videoId".into(), json!(video_id));
    // Keep the independent track name for caption validation. This is
    // not the display title and must never be filled from the flat row.
    if let Some(track) = clean(&info["track"], 512) {
        fields.insert("track".into(), json!(track));
    } else if !info["track"].is_null() {
        fields.insert("invalidTrack".into(), json!(true));
    }
    if info["is_live"] == true
        || info["was_live"] == true
        || matches!(
            info["live_status"].as_str(),
            Some("is_live" | "was_live" | "post_live" | "is_upcoming")
        )
    {
        fields.insert("live".into(), json!(true));
    }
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
    // The channel feeds the caption fallback in `fill_track`; it never sets the
    // artist by itself.
    if let Some(channel) = clean(&info["channel"], 256).or_else(|| clean(&info["uploader"], 256)) {
        fields.insert("channelName".into(), json!(channel));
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
    // Even an ID alone can corroborate the saved video's channel.
    Some(Value::Object(fields))
}

fn blank(value: &Option<String>) -> bool {
    value.as_ref().is_none_or(|text| text.trim().is_empty())
}

/// Fill the empty, non-manual music fields of a YouTube video row from the
/// extraction of the exact same video. Returns whether anything changed.
pub fn fill_track(track: &mut Track, candidate: &Candidate, captured_at: &str) -> bool {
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
        } else if let Some(artist) = caption_channel_artist(track, fields) {
            track.artist = artist;
            sources.push(("artist", "captionChannelMatch"));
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
    // Keep exact-video evidence even for composer captions that cannot
    // supply a display artist. Never replace an existing channel or runtime.
    let mut evidence_changed = false;
    if crate::youtube_enrichment::needs_enrichment(track) {
        if let Some(channel) = clean(&fields["channelName"], 256) {
            if crate::youtube_enrichment::Subject::from_track(track)
                .channel
                .is_empty()
            {
                if !track.provenance.is_object() {
                    track.provenance = json!({});
                }
                track.provenance["channelName"] = json!(channel);
                evidence_changed = true;
            }
        }
        if track.duration_seconds.is_none()
            && track.provenance["manualFields"]["durationSeconds"] != true
        {
            if let Some(duration) = candidate
                .duration_seconds
                .filter(|d| d.is_finite() && *d > 0.0)
            {
                track.duration_seconds = Some(duration);
                evidence_changed = true;
            }
        }
    }
    if sources.is_empty() {
        return evidence_changed;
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
pub fn update_saved_row(store: &crate::storage::Store, candidate: &Candidate) {
    let Ok(Some(mut row)) = store.get_track(&candidate.id) else {
        return;
    };
    if fill_track(&mut row, candidate, &chrono::Utc::now().to_rfc3339()) {
        if store.cache_track(&row).is_err() {
            return;
        }
    }
    if crate::youtube_enrichment::needs_enrichment(&row) {
        crate::youtube_enrichment_runner::request(&row.id);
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
        // A channel alone no longer yields an artist, but is kept for the
        // caption-channel match.
        let label = extractor_music_fields(&topic).unwrap();
        assert_eq!(label["channelName"], "Some Label");
        assert!(label["artist"].is_null() && label["topicArtist"].is_null());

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

    fn caption_candidate(channel: &str) -> Candidate {
        Candidate {
            id: "youtube:mhxysxREVlc".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=mhxysxREVlc".into(),
            source_metadata: Some(json!({
                "resolvedProviderId": "mhxysxREVlc",
                FIELDS_KEY: direct_music_fields(
                    "mhxysxREVlc",
                    &json!({"author": channel}),
                    &Value::Null,
                ),
            })),
            ..Candidate::default()
        }
    }

    fn caption_row(title: &str) -> Track {
        Track {
            id: "youtube:mhxysxREVlc".into(),
            provider: "youtube".into(),
            provider_id: "mhxysxREVlc".into(),
            title: title.into(),
            provenance: json!({"sourceKind": "audioSearch", "uploader": "Goran Bregovic"}),
            ..Track::default()
        }
    }

    #[test]
    fn direct_fields_use_topic_author_and_ignore_other_authors() {
        let topic =
            direct_music_fields("v", &json!({"author": "Some Artist - Topic"}), &Value::Null);
        assert_eq!(topic["topicArtist"], "Some Artist");
        let plain = direct_music_fields("v", &json!({"author": "Some Label"}), &Value::Null);
        assert!(plain.get("topicArtist").is_none());
        assert_eq!(plain["channelName"], "Some Label");
    }

    #[test]
    fn caption_matching_the_channel_sets_the_artist_but_keeps_the_title() {
        let title = "Goran Bregovi\u{107} - Ederlezi avela - (audio) - 1988";
        let mut row = caption_row(title);
        assert!(fill_track(
            &mut row,
            &caption_candidate("Goran Bregovic"),
            "now"
        ));
        assert_eq!(row.artist, "Goran Bregovi\u{107}");
        assert_eq!(row.title, title);
        let source = &row.provenance["fieldSources"]["artist"];
        assert_eq!(source["basis"], "captionChannelMatch");
        assert_eq!(source["verified"], false);
        assert_eq!(source["provider"], "youtube");
        let mut dashes = caption_row("Goran Bregovic \u{2013} Kalashnikov");
        assert!(fill_track(
            &mut dashes,
            &caption_candidate("Goran Bregovic - Topic"),
            "now"
        ));
        assert_eq!(dashes.artist, "Goran Bregovic");
        // Stored provenance uploader also suffices.
        let mut stored = caption_row("Goran Bregovic \u{2014} Kalashnikov");
        assert!(fill_track(&mut stored, &caption_candidate("Other"), "now"));
        assert_eq!(stored.artist, "Goran Bregovic");
    }

    #[test]
    fn metadata_regression_composer_caption_retains_evidence_on_reload() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&dir.path().join("test.sqlite")).unwrap();
        let mut row = autoplay_track();
        row.provenance = json!({});
        store.save_library_tracks(&[row.clone()]).unwrap();
        let mut candidate =
            candidate_for(&json!({"id":row.provider_id,"channel":"Daniil Trifonov"}));
        candidate.duration_seconds = Some(215.0);
        update_saved_row(&store, &candidate);
        let saved = store.get_track(&row.id).unwrap().unwrap();
        let subject = crate::youtube_enrichment::Subject::from_track(&saved);
        assert!(saved.artist.is_empty());
        assert_eq!(subject.channel, "Daniil Trifonov");
        assert_eq!(subject.duration_seconds, Some(215.0));
    }

    #[test]
    fn metadata_regression_id_only_extraction_uses_stored_channel() {
        let mut row = caption_row("Goran Bregović - Ederlezi");
        row.provider_id = "h1hFfuTJDp4".into();
        row.id = format!("youtube:{}", row.provider_id);
        row.provenance = json!({"remotePlaylist":true,"channelName":"Goran Bregovic"});
        let candidate = Candidate {
            id: row.id.clone(),
            provider: "youtube".into(),
            source_metadata: Some(
                json!({"resolvedProviderId":row.provider_id,FIELDS_KEY:extractor_music_fields(&json!({"id":row.provider_id}))}),
            ),
            ..Default::default()
        };
        let mut unrelated = row.clone();
        unrelated.provenance["channelName"] = json!("Record Label");
        assert!(!fill_track(&mut unrelated, &candidate, "now"));
        assert!(fill_track(&mut row, &candidate, "now"));
        assert_eq!(row.artist, "Goran Bregović");
        assert_eq!(
            row.provenance["fieldSources"]["artist"]["basis"],
            "captionChannelMatch"
        );
    }

    #[test]
    fn extractor_channel_feeds_the_caption_fallback() {
        let only_channel = extractor_music_fields(
            &json!({"id":"mhxysxREVlc","channel":"Goran Bregovic","uploader":"Other"}),
        )
        .unwrap();
        assert_eq!(only_channel["channelName"], "Goran Bregovic");
        let uploader =
            extractor_music_fields(&json!({"id":"mhxysxREVlc","uploader":"Goran Bregovic"}))
                .unwrap();
        assert_eq!(uploader["channelName"], "Goran Bregovic");
        assert_eq!(
            extractor_music_fields(&json!({"id":"mhxysxREVlc"})),
            Some(json!({"videoId":"mhxysxREVlc"}))
        );
        let mut row = caption_row("Goran Bregovi\u{107} - Ederlezi - (audio) - 1988");
        row.provenance = json!({"sourceKind": "audioSearch"});
        let candidate = Candidate {
            id: row.id.clone(),
            provider: "youtube".into(),
            source_metadata: Some(json!({
                "resolvedProviderId": row.provider_id,
                FIELDS_KEY: only_channel,
            })),
            ..Candidate::default()
        };
        assert!(fill_track(&mut row, &candidate, "now"));
        assert_eq!(row.artist, "Goran Bregovi\u{107}");
        assert_eq!(
            row.provenance["fieldSources"]["artist"]["basis"],
            "captionChannelMatch"
        );
        // A different channel never supplies the artist.
        let mut other = caption_row("Goran Bregovi\u{107} - Ederlezi");
        other.provenance = json!({});
        let wrong =
            extractor_music_fields(&json!({"id":"mhxysxREVlc","channel":"Some Label"})).unwrap();
        let candidate = Candidate {
            source_metadata: Some(
                json!({"resolvedProviderId": other.provider_id, FIELDS_KEY: wrong}),
            ),
            ..candidate
        };
        fill_track(&mut other, &candidate, "now");
        assert!(other.artist.is_empty());
    }

    #[test]
    fn caption_fallback_has_negatives() {
        let mismatch = |title: &str, channel: &str| {
            let mut row = caption_row(title);
            row.provenance = json!({});
            fill_track(&mut row, &caption_candidate(channel), "now");
            row.artist
        };
        assert_eq!(mismatch("Someone Else - Song", "Goran Bregovic"), "");
        assert_eq!(mismatch("No Viviré - Gipsy Kings", "Gipsy Kings"), "");
        assert_eq!(mismatch("Goran Bregovic Ederlezi", "Goran Bregovic"), "");
        assert_eq!(mismatch("Goran Bregovic - ", "Goran Bregovic"), "");
        let mut manual = caption_row("Goran Bregovic - Song");
        manual.provenance["manualFields"] = json!({"artist": true});
        fill_track(&mut manual, &caption_candidate("Goran Bregovic"), "now");
        assert_eq!(manual.artist, "");
    }
}
