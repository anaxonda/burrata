//! App adapter for the pure metadata normalization in `burrata_core`.
use serde_json::Value;

pub use burrata_core::metadata_normalization::{
    infer_live_performance, normalize_catalog_live_download, normalize_selected_track,
    LivePerformanceInference,
};
pub(crate) use burrata_core::metadata_normalization::{
    preserve_structured_youtube_search_fields, split_source_credit_title,
};

/// Undo the old search import's delimiter guess only when the untouched pair
/// still reproduces that guess from the caption of the same video.
pub(crate) fn repair_legacy_youtube_caption(track: &mut Value) {
    burrata_core::metadata_normalization::repair_legacy_youtube_caption_with(
        track,
        crate::acquisition::youtube_video_id,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use burrata_core::{metadata_normalization::repair_legacy_youtube_caption_with, models::Track};
    use serde_json::json;

    fn legacy_youtube_caption() -> Value {
        json!({
            "provider": "youtube",
            "providerId": "LSHM_bkSYQI",
            "id": "youtube:LSHM_bkSYQI",
            "sourceUrl": "https://www.youtube.com/watch?v=LSHM_bkSYQI",
            "artist": "No Viviré",
            "title": "Gipsy Kings",
            "provenance": {
                "sourceKind": "audioSearch",
                "artistSource": "inferred_from_title",
                "weakFields": {"artist": true, "title": true},
                "audioCandidate": {
                    "provider": "youtube",
                    "id": "youtube:LSHM_bkSYQI",
                    "url": "https://www.youtube.com/watch?v=LSHM_bkSYQI",
                    "title": "No Viviré - Gipsy Kings"
                }
            }
        })
    }

    #[test]
    fn youtube_caption_repair_requires_untouched_fields_from_the_same_video() {
        let mut track = legacy_youtube_caption();
        for (field, wrong) in [
            (
                "/provenance/audioCandidate/id",
                json!("youtube:another_id!"),
            ),
            (
                "/provenance/audioCandidate/url",
                json!("https://www.youtube.com/watch?v=4xo5tQUAqeA"),
            ),
            ("/title", json!("Different title")),
            ("/provenance/weakFields/artist", json!(false)),
        ] {
            let mut changed = track.clone();
            *changed.pointer_mut(field).unwrap() = wrong;
            let before = changed.clone();
            repair_legacy_youtube_caption(&mut changed);
            assert_eq!(changed, before, "{field}");
        }
        repair_legacy_youtube_caption(&mut track);
        assert_eq!(track["title"], "No Viviré - Gipsy Kings");
        assert_eq!(track["artist"], "");
        assert_eq!(track["provenance"]["artistSource"], "unknown");
    }

    #[test]
    fn youtube_caption_repair_resolves_id_only_after_local_guards() {
        for (url, accepted) in [
            ("https://www.youtube.com/watch?v=LSHM_bkSYQI", true),
            ("http://youtu.be/LSHM_bkSYQI", true),
            ("https://music.youtube.com/watch?v=LSHM_bkSYQI", true),
            ("https://user@www.youtube.com/watch?v=LSHM_bkSYQI", false),
            ("https://youtube.example/watch?v=LSHM_bkSYQI", false),
            ("not a URL", false),
        ] {
            let mut track = legacy_youtube_caption();
            track["sourceUrl"] = json!(url);
            track["provenance"]["audioCandidate"]["url"] = json!(url);
            let before = track.clone();
            let mut calls = 0;
            repair_legacy_youtube_caption_with(&mut track, |observed| {
                calls += 1;
                assert_eq!(observed, url);
                crate::acquisition::youtube_video_id(observed)
            });
            assert_eq!(calls, 1, "{url}");
            let mut expected = before;
            if accepted {
                let caption = "No Viviré - Gipsy Kings";
                expected["artist"] = json!("");
                expected["title"] = json!(caption);
                expected["provenance"]["artistSource"] = json!("unknown");
                expected["provenance"]["parsedTitle"] =
                    json!(crate::recording_identity::parse_title(caption));
            }
            assert_eq!(track, expected, "{url}");
        }

        let mut track = legacy_youtube_caption();
        let before = track.clone();
        let mut calls = 0;
        repair_legacy_youtube_caption_with(&mut track, |_| {
            calls += 1;
            Some("4xo5tQUAqeA".into())
        });
        assert_eq!(calls, 1);
        assert_eq!(track, before);

        for (field, value) in [
            ("/playbackRange", json!({"startTime": 1})),
            ("/provenance/manualFields", json!({"title": true})),
            ("/provenance/weakFields/title", json!(false)),
            ("/sourceUrl", json!("http://youtu.be/LSHM_bkSYQI")),
            ("/title", json!("No Viviré - Gipsy Kings")),
        ] {
            let mut track = legacy_youtube_caption();
            let (parent, key) = field.rsplit_once('/').unwrap();
            track.pointer_mut(parent).unwrap()[key] = value;
            let before = track.clone();
            repair_legacy_youtube_caption_with(&mut track, |_| panic!("eager parse: {field}"));
            assert_eq!(track, before, "{field}");
        }
    }

    #[test]
    fn catalog_live_download_gets_source_identity_and_drops_studio_recording_metadata() {
        let mut track = Track {
            id: "musicbrainz:recording-1".into(),
            provider: "musicbrainz".into(),
            provider_id: "recording-1".into(),
            source_url: "https://musicbrainz.org/recording/recording-1".into(),
            artist: "Big Thief".into(),
            title: "Mary".into(),
            album: Some("Capacity".into()),
            release_date: Some("2017-06-09".into()),
            isrc: Some("USXX11700001".into()),
            label: Some("Label".into()),
            catalog_number: Some("CAT-1".into()),
            bpm: Some(120.0),
            key: Some("Am".into()),
            artwork_url: Some("https://coverartarchive.org/studio-cover".into()),
            ..Default::default()
        };
        let selected_catalog_before = track.clone();
        let temp = tempfile::tempdir().unwrap();
        let store =
            crate::storage_open::open_store(&temp.path().join("catalog-identity.sqlite")).unwrap();
        store.save_track(&track).unwrap();
        assert!(normalize_catalog_live_download(
            &mut track,
            "Big Thief Perform “Mary” | Pitchfork Music Festival 2018",
            "https://www.youtube.com/watch?v=video123456",
            "video123456",
            Some("https://i.ytimg.com/live-source.jpg"),
            Some(240.0),
        )
        .unwrap());
        assert_eq!(track.id, "youtube:video123456");
        assert_eq!(track.artist, "Big Thief");
        assert_eq!(track.title, "Mary");
        assert_eq!(
            track.version.as_deref(),
            Some("Live at Pitchfork Music Festival 2018")
        );
        assert!(track.album.is_none() && track.release_date.is_none() && track.isrc.is_none());
        assert!(
            track.label.is_none()
                && track.catalog_number.is_none()
                && track.bpm.is_none()
                && track.key.is_none()
        );
        assert_eq!(
            track.artwork_url.as_deref(),
            Some("https://i.ytimg.com/live-source.jpg")
        );
        assert_eq!(
            track.provenance["selectedCatalogTrack"]["id"],
            selected_catalog_before.id
        );
        assert_eq!(selected_catalog_before.album.as_deref(), Some("Capacity"));
        assert_eq!(
            selected_catalog_before.release_date.as_deref(),
            Some("2017-06-09")
        );
        let stored_catalog = store.get_track("musicbrainz:recording-1").unwrap().unwrap();
        assert_eq!(stored_catalog.album.as_deref(), Some("Capacity"));
        assert_eq!(stored_catalog.release_date.as_deref(), Some("2017-06-09"));
        assert_eq!(stored_catalog.provider, "musicbrainz");
    }
}
